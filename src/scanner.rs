use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

const DEFAULT_LARGE_FILE_BYTES: u64 = 100 * 1024 * 1024;
const VIRTUAL_ROOTS: [&str; 4] = ["/dev", "/proc", "/run", "/sys"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    pub device: u64,
    pub inode: u64,
    pub hidden: bool,
    pub log: bool,
    pub cache: bool,
    pub large: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanOptions {
    pub large_threshold: u64,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            large_threshold: DEFAULT_LARGE_FILE_BYTES,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScanResult {
    pub files: Vec<FileEntry>,
    pub scanned_files: u64,
    pub total_bytes: u64,
    pub errors: u64,
}

pub fn scan(root: &Path, options: ScanOptions) -> Result<ScanResult, String> {
    let metadata =
        fs::metadata(root).map_err(|error| format!("cannot access {}: {error}", root.display()))?;
    if !metadata.is_dir() {
        return Err(format!("scan root is not a directory: {}", root.display()));
    }

    let root = root.to_path_buf();
    let scan_whole_system = root == Path::new("/");
    let mut files = Vec::new();
    let mut total_bytes = 0_u64;
    let mut errors = 0_u64;

    let walker = WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| should_visit(entry, scan_whole_system));

    for item in walker {
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                errors += 1;
                continue;
            }
        };

        if !entry.file_type().is_file() {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        let size = metadata.len();
        let path = entry.into_path();
        let kinds = classify(&path, size, options.large_threshold);
        total_bytes = total_bytes.saturating_add(size);
        files.push(FileEntry {
            path,
            size,
            device: metadata.dev(),
            inode: metadata.ino(),
            hidden: kinds.hidden,
            log: kinds.log,
            cache: kinds.cache,
            large: kinds.large,
        });
    }

    files.sort_unstable_by(|left, right| {
        right
            .size
            .cmp(&left.size)
            .then_with(|| left.path.cmp(&right.path))
    });

    Ok(ScanResult {
        scanned_files: files.len() as u64,
        files,
        total_bytes,
        errors,
    })
}

fn should_visit(entry: &DirEntry, scan_whole_system: bool) -> bool {
    let path = entry.path();
    if entry.depth() > 0 && is_trash_path(path) {
        return false;
    }

    !scan_whole_system
        || entry.depth() == 0
        || !VIRTUAL_ROOTS
            .iter()
            .any(|virtual_root| path.starts_with(virtual_root))
}

fn classify(path: &Path, size: u64, large_file_bytes: u64) -> FileKinds {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let extension = path
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let components: Vec<String> = path
        .components()
        .filter_map(component_text)
        .map(str::to_ascii_lowercase)
        .collect();

    FileKinds {
        hidden: path
            .components()
            .filter_map(component_text)
            .any(is_hidden_name),
        log: extension == "log"
            || matches!(name.to_ascii_lowercase().as_str(), "journal" | "syslog")
            || components
                .iter()
                .any(|part| matches!(part.as_str(), "log" | "logs")),
        cache: matches!(extension.as_str(), "cache" | "tmp" | "temp")
            || name.ends_with('~')
            || components
                .iter()
                .any(|part| matches!(part.as_str(), ".cache" | "cache" | "caches")),
        large: size >= large_file_bytes,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FileKinds {
    hidden: bool,
    log: bool,
    cache: bool,
    large: bool,
}

fn component_text(component: Component<'_>) -> Option<&str> {
    match component {
        Component::Normal(value) => value.to_str(),
        _ => None,
    }
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

fn is_trash_path(path: &Path) -> bool {
    let parts: Vec<&str> = path.components().filter_map(component_text).collect();
    parts
        .windows(3)
        .any(|window| window[0] == ".local" && window[1] == "share" && window[2] == "Trash")
        || parts
            .iter()
            .any(|part| *part == ".Trash" || part.starts_with(".Trash-"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock must be after Unix epoch")
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("dsweep-test-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("file has parent")).expect("create parent");
            fs::write(&path, bytes).expect("write fixture");
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scans_classifies_and_sorts_files() {
        let dir = TestDir::new();
        let hidden = dir.write(".secret", b"12");
        let log = dir.write("var/log/app.log", b"1234");
        let cache = dir.write(".cache/thumb.tmp", b"123");
        let large = dir.write("video.bin", b"12345");

        let result = scan(&dir.0, ScanOptions { large_threshold: 5 }).expect("scan succeeds");

        assert_eq!(result.errors, 0);
        assert_eq!(result.scanned_files, 4);
        assert_eq!(result.total_bytes, 14);
        assert_eq!(result.files[0].path, large);
        assert!(result.files[0].large);
        assert!(find(&result, &hidden).hidden);
        assert!(find(&result, &log).log);
        assert!(find(&result, &cache).cache);
    }

    #[test]
    fn skips_freedesktop_trash_contents() {
        let dir = TestDir::new();
        let kept = dir.write("keep.log", b"ok");
        dir.write(".local/share/Trash/files/deleted.log", b"deleted");

        let result = scan(&dir.0, ScanOptions::default()).expect("scan succeeds");

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, kept);
    }

    #[test]
    fn rejects_a_file_as_scan_root() {
        let dir = TestDir::new();
        let file = dir.write("plain.txt", b"data");

        let error = scan(&file, ScanOptions::default()).expect_err("file root must fail");

        assert!(error.contains("not a directory"));
    }

    fn find<'a>(result: &'a ScanResult, path: &Path) -> &'a FileEntry {
        result
            .files
            .iter()
            .find(|entry| entry.path == path)
            .expect("fixture is present")
    }
}
