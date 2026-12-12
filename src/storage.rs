use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

const MOUNTINFO: &str = "/proc/self/mountinfo";
const SYS_DEV_BLOCK: &str = "/sys/dev/block";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HddMount {
    pub mount_point: PathBuf,
    pub device: String,
    pub covers_root: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MountEntry {
    id: u64,
    device_id: String,
    mount_point: PathBuf,
    device: String,
}

pub fn detect_hdd_mounts(root: &Path) -> Result<Vec<HddMount>, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", root.display()))?;
    let mountinfo =
        fs::read(MOUNTINFO).map_err(|error| format!("cannot read {MOUNTINFO}: {error}"))?;
    let entries = parse_mountinfo(&mountinfo);
    let selected = select_mounts(&entries, &root);
    let mut mounts = Vec::new();

    for (entry, covers_root) in selected {
        let sys_device = Path::new(SYS_DEV_BLOCK).join(&entry.device_id);
        if !sys_device.exists() {
            continue;
        }

        let mut visited = HashSet::new();
        if rotational(&sys_device, &mut visited).unwrap_or(false) {
            mounts.push(HddMount {
                mount_point: entry.mount_point.clone(),
                device: entry.device.clone(),
                covers_root,
            });
        }
    }

    Ok(dedupe_mounts(mounts))
}

fn parse_mountinfo(contents: &[u8]) -> Vec<MountEntry> {
    contents
        .split(|byte| *byte == b'\n')
        .filter_map(parse_mountinfo_line)
        .collect()
}

fn parse_mountinfo_line(line: &[u8]) -> Option<MountEntry> {
    let fields: Vec<&[u8]> = line
        .split(|byte| *byte == b' ')
        .filter(|field| !field.is_empty())
        .collect();
    let separator = fields.iter().position(|field| *field == b"-")?;
    if fields.len() <= separator + 2 || separator < 6 {
        return None;
    }

    let id = std::str::from_utf8(fields[0]).ok()?.parse().ok()?;
    let device_id = std::str::from_utf8(fields[2]).ok()?.to_owned();
    valid_device_id(&device_id).then_some(())?;

    Some(MountEntry {
        id,
        device_id,
        mount_point: PathBuf::from(OsString::from_vec(unescape_mount_field(fields[4])?)),
        device: String::from_utf8_lossy(&unescape_mount_field(fields[separator + 2])?).into_owned(),
    })
}

fn valid_device_id(value: &str) -> bool {
    let Some((major, minor)) = value.split_once(':') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
}

fn unescape_mount_field(value: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        if value[index] == b'\\' {
            let digits = value.get(index + 1..index + 4)?;
            if digits.iter().all(|digit| matches!(digit, b'0'..=b'7')) {
                let byte = (digits[0] - b'0') * 64 + (digits[1] - b'0') * 8 + digits[2] - b'0';
                decoded.push(byte);
                index += 4;
                continue;
            }
        }
        decoded.push(value[index]);
        index += 1;
    }
    Some(decoded)
}

fn select_mounts<'a>(entries: &'a [MountEntry], root: &Path) -> Vec<(&'a MountEntry, bool)> {
    // Keep only the newest visible mount when mount points are stacked.
    let mut visible: HashMap<&Path, &MountEntry> = HashMap::new();
    for entry in entries {
        visible
            .entry(&entry.mount_point)
            .and_modify(|current| {
                if entry.id > current.id {
                    *current = entry;
                }
            })
            .or_insert(entry);
    }

    let backing = visible
        .values()
        .filter(|entry| root.starts_with(&entry.mount_point))
        .max_by(|left, right| {
            left.mount_point
                .components()
                .count()
                .cmp(&right.mount_point.components().count())
                .then_with(|| left.id.cmp(&right.id))
        })
        .copied();

    let mut selected: Vec<(&MountEntry, bool)> = visible
        .values()
        .filter(|entry| entry.mount_point.starts_with(root))
        .map(|entry| {
            (
                *entry,
                backing.is_some_and(|backing| backing.id == entry.id),
            )
        })
        .collect();

    if let Some(backing) = backing
        && !selected.iter().any(|(entry, _)| entry.id == backing.id)
    {
        selected.push((backing, true));
    }
    selected.sort_unstable_by(|(left, _), (right, _)| left.mount_point.cmp(&right.mount_point));
    selected
}

fn rotational(device: &Path, visited: &mut HashSet<PathBuf>) -> Option<bool> {
    let identity = device
        .canonicalize()
        .unwrap_or_else(|_| device.to_path_buf());
    if !visited.insert(identity) {
        return None;
    }

    let slaves = fs::read_dir(device.join("slaves"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect::<Vec<_>>();

    if !slaves.is_empty() {
        let mut known = false;
        for slave in slaves {
            match rotational(&slave, visited) {
                Some(true) => return Some(true),
                Some(false) => known = true,
                None => {}
            }
        }
        return known.then_some(false);
    }

    let canonical = device.canonicalize().ok()?;
    sysfs_ancestors(&canonical).find_map(|candidate| {
        fs::read_to_string(candidate.join("queue/rotational"))
            .ok()
            .and_then(|value| parse_rotational(&value))
    })
}

fn sysfs_ancestors(path: &Path) -> impl Iterator<Item = &Path> {
    path.ancestors()
        .take_while(|candidate| candidate.starts_with("/sys"))
}

fn parse_rotational(value: &str) -> Option<bool> {
    match value.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn dedupe_mounts(mounts: Vec<HddMount>) -> Vec<HddMount> {
    let mut unique: HashMap<(PathBuf, String), bool> = HashMap::new();
    for mount in mounts {
        unique
            .entry((mount.mount_point, mount.device))
            .and_modify(|covers_root| *covers_root |= mount.covers_root)
            .or_insert(mount.covers_root);
    }

    let mut mounts: Vec<HddMount> = unique
        .into_iter()
        .map(|((mount_point, device), covers_root)| HddMount {
            mount_point,
            device,
            covers_root,
        })
        .collect();
    mounts.sort_unstable_by(|left, right| {
        left.mount_point
            .cmp(&right.mount_point)
            .then_with(|| left.device.cmp(&right.device))
    });
    mounts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, device_id: &str, mount_point: &str, device: &str) -> MountEntry {
        MountEntry {
            id,
            device_id: device_id.into(),
            mount_point: mount_point.into(),
            device: device.into(),
        }
    }

    #[test]
    fn parses_mountinfo_escapes_and_optional_fields() {
        let line =
            b"42 25 8:1 / /media/My\\040Disk rw,nosuid shared:7 - ext4 /dev/disk\\134name rw";

        let parsed = parse_mountinfo_line(line).expect("valid mountinfo line");

        assert_eq!(parsed.id, 42);
        assert_eq!(parsed.device_id, "8:1");
        assert_eq!(parsed.mount_point, Path::new("/media/My Disk"));
        assert_eq!(parsed.device, "/dev/disk\\name");
    }

    #[test]
    fn selects_backing_mount_and_nested_mounts() {
        let entries = vec![
            entry(1, "8:1", "/", "/dev/sda1"),
            entry(2, "8:2", "/home", "/dev/sda2"),
            entry(3, "8:3", "/home/user/archive", "/dev/sdb1"),
            entry(4, "8:4", "/opt", "/dev/sdc1"),
        ];

        let selected = select_mounts(&entries, Path::new("/home/user"));

        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0], (&entries[1], true));
        assert_eq!(selected[1], (&entries[2], false));
    }

    #[test]
    fn newest_stacked_mount_is_visible() {
        let entries = vec![
            entry(10, "8:1", "/data", "/dev/sda1"),
            entry(12, "8:2", "/data", "/dev/sdb1"),
        ];

        let selected = select_mounts(&entries, Path::new("/data/project"));

        assert_eq!(selected, vec![(&entries[1], true)]);
    }

    #[test]
    fn deduplicates_and_sorts_mounts() {
        let mounts = vec![
            HddMount {
                mount_point: "/z".into(),
                device: "/dev/sdb1".into(),
                covers_root: false,
            },
            HddMount {
                mount_point: "/a".into(),
                device: "/dev/sda1".into(),
                covers_root: false,
            },
            HddMount {
                mount_point: "/a".into(),
                device: "/dev/sda1".into(),
                covers_root: true,
            },
        ];

        let result = dedupe_mounts(mounts);

        assert_eq!(result.len(), 2);
        assert_eq!(result[0].mount_point, Path::new("/a"));
        assert!(result[0].covers_root);
        assert_eq!(result[1].mount_point, Path::new("/z"));
    }

    #[test]
    fn checks_partition_then_parent_block_device() {
        let paths: Vec<&Path> =
            sysfs_ancestors(Path::new("/sys/devices/pci0000:00/block/sda/sda1")).collect();

        assert_eq!(
            paths[0],
            Path::new("/sys/devices/pci0000:00/block/sda/sda1")
        );
        assert_eq!(paths[1], Path::new("/sys/devices/pci0000:00/block/sda"));
        assert_eq!(paths.last(), Some(&Path::new("/sys")));
        assert_eq!(parse_rotational("1\n"), Some(true));
        assert_eq!(parse_rotational("0\n"), Some(false));
    }
}
