use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const API_URL: &str = "https://api.github.com/repos/doanhnguyen1311/d-sweep/releases/latest";
const RELEASE_BASE: &str = "https://github.com/doanhnguyen1311/d-sweep/releases/download";
const USER_AGENT: &str = concat!(
    "DSweep/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/doanhnguyen1311/d-sweep)"
);
const MAX_RELEASE_JSON: u64 = 1024 * 1024;
const MAX_CHECKSUM: u64 = 64 * 1024;
const MAX_DEB_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub page_url: String,
    pub deb_url: String,
    pub checksum_url: String,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub fn check_latest(current_version: &str) -> Result<Option<ReleaseInfo>, String> {
    let agent = http_agent(Duration::from_secs(20));
    let mut response = agent
        .get(API_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|error| format!("GitHub release check failed: {error}"))?;
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_RELEASE_JSON)
        .read_to_vec()
        .map_err(|error| format!("GitHub release response is invalid: {error}"))?;

    parse_latest_release(current_version, &body)
}

/// Downloads and installs a release. Call only after explicit user consent.
pub fn download_verify_and_install(release: &ReleaseInfo) -> Result<String, String> {
    let expected_deb_name = validate_release_info(release)?;
    let agent = http_agent(Duration::from_secs(10 * 60));

    let mut checksum_response = agent
        .get(&release.checksum_url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("checksum download failed: {error}"))?;
    let checksum_text = checksum_response
        .body_mut()
        .with_config()
        .limit(MAX_CHECKSUM)
        .read_to_string()
        .map_err(|error| format!("checksum response is invalid: {error}"))?;
    let expected_checksum = parse_checksum(&checksum_text, &expected_deb_name)?;

    let temp_dir = PrivateTempDir::create()?;
    let deb_path = temp_dir.path.join(&expected_deb_name);
    let mut deb_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&deb_path)
        .map_err(|error| format!("cannot create temporary package: {error}"))?;

    let response = agent
        .get(&release.deb_url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("package download failed: {error}"))?;
    let mut reader = response
        .into_body()
        .into_with_config()
        .limit(MAX_DEB_BYTES)
        .reader();
    let actual_checksum = copy_and_hash(&mut reader, &mut deb_file)
        .map_err(|error| format!("package download failed: {error}"))?;
    deb_file
        .sync_all()
        .map_err(|error| format!("cannot save downloaded package: {error}"))?;
    drop(deb_file);

    if actual_checksum != expected_checksum {
        return Err(format!(
            "package checksum mismatch: expected {expected_checksum}, got {actual_checksum}"
        ));
    }

    let output = install_verified_copy(&deb_path, &expected_checksum)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "package installer failed ({}): {}",
            output.status,
            truncate(stderr.trim(), 8192)
        ));
    }

    Ok(format!("DSweep {} installed successfully", release.version))
}

fn install_verified_copy(
    deb_path: &std::path::Path,
    expected_checksum: &str,
) -> Result<std::process::Output, String> {
    const INSTALL_SCRIPT: &str = r#"set -eu
source_deb=$1
expected_hash=$2
install_dir=$(/usr/bin/mktemp -d /var/tmp/dsweep-update.XXXXXX)
trap '/bin/rm -rf -- "$install_dir"' EXIT HUP INT TERM
root_deb=$install_dir/package.deb
/usr/bin/install -o root -g root -m 0600 -- "$source_deb" "$root_deb"
actual_hash=$(/usr/bin/sha256sum "$root_deb")
actual_hash=${actual_hash%% *}
[ "$actual_hash" = "$expected_hash" ] || exit 65
/usr/bin/apt-get install -y -- "$root_deb"
"#;

    let mut command = if effective_uid() == Some(0) {
        Command::new("/bin/sh")
    } else {
        let mut command = Command::new("/usr/bin/pkexec");
        command.arg("/bin/sh");
        command
    };
    command
        .arg("-c")
        .arg(INSTALL_SCRIPT)
        .arg("dsweep-update")
        .arg(deb_path)
        .arg(expected_checksum)
        .output()
        .map_err(|error| format!("cannot start package installer: {error}"))
}

fn parse_latest_release(current_version: &str, body: &[u8]) -> Result<Option<ReleaseInfo>, String> {
    let current = parse_version(current_version, "current version")?;
    let release: GitHubRelease = serde_json::from_slice(body)
        .map_err(|error| format!("cannot parse GitHub release JSON: {error}"))?;

    if release.draft || release.prerelease {
        return Ok(None);
    }

    let latest = parse_version(&release.tag_name, "release tag")?;
    if latest <= current {
        return Ok(None);
    }

    let version = latest.to_string();
    let deb_name = format!("dsweep_{version}_amd64.deb");
    let checksum_name = format!("{deb_name}.sha256");
    let deb_url = exact_asset_url(&release.assets, &deb_name)?;
    let checksum_url = exact_asset_url(&release.assets, &checksum_name)?;
    let expected_page = format!(
        "https://github.com/doanhnguyen1311/d-sweep/releases/tag/{}",
        release.tag_name
    );
    if release.html_url != expected_page {
        return Err("GitHub release page URL is not the expected repository URL".to_string());
    }

    let info = ReleaseInfo {
        version,
        tag: release.tag_name,
        page_url: release.html_url,
        deb_url,
        checksum_url,
    };
    validate_release_info(&info)?;
    Ok(Some(info))
}

fn exact_asset_url(assets: &[GitHubAsset], expected_name: &str) -> Result<String, String> {
    let matches: Vec<&GitHubAsset> = assets
        .iter()
        .filter(|asset| asset.name == expected_name)
        .collect();
    if matches.len() != 1 {
        return Err(format!(
            "release must contain exactly one asset named {expected_name}"
        ));
    }
    Ok(matches[0].browser_download_url.clone())
}

fn validate_release_info(release: &ReleaseInfo) -> Result<String, String> {
    let version = parse_version(&release.version, "release version")?;
    let tag_version = parse_version(&release.tag, "release tag")?;
    if version != tag_version {
        return Err("release version and tag do not match".to_string());
    }

    let version = version.to_string();
    let deb_name = format!("dsweep_{version}_amd64.deb");
    let expected_prefix = format!("{RELEASE_BASE}/{}/", release.tag);
    if release.deb_url != format!("{expected_prefix}{deb_name}") {
        return Err("package URL is not the expected DSweep GitHub asset".to_string());
    }
    if release.checksum_url != format!("{expected_prefix}{deb_name}.sha256") {
        return Err("checksum URL is not the expected DSweep GitHub asset".to_string());
    }
    if release.page_url
        != format!(
            "https://github.com/doanhnguyen1311/d-sweep/releases/tag/{}",
            release.tag
        )
    {
        return Err("release page URL is not the expected DSweep GitHub page".to_string());
    }
    Ok(deb_name)
}

fn parse_version(value: &str, label: &str) -> Result<Version, String> {
    let normalized = value.strip_prefix('v').unwrap_or(value);
    Version::parse(normalized).map_err(|error| format!("invalid {label} {value:?}: {error}"))
}

fn parse_checksum(contents: &str, expected_filename: &str) -> Result<String, String> {
    let mut nonempty = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let line = nonempty
        .next()
        .ok_or_else(|| "checksum file is empty".to_string())?;
    if nonempty.next().is_some() {
        return Err("checksum file must contain exactly one non-empty line".to_string());
    }

    let mut fields = line.split_whitespace();
    let digest = fields
        .next()
        .ok_or_else(|| "checksum digest is missing".to_string())?;
    let filename = fields
        .next()
        .ok_or_else(|| "checksum filename is missing".to_string())?
        .trim_start_matches('*');
    if fields.next().is_some() || filename != expected_filename {
        return Err("checksum filename does not match the package".to_string());
    }
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("checksum is not a valid SHA-256 digest".to_string());
    }
    Ok(digest.to_ascii_lowercase())
}

fn http_agent(global_timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(global_timeout))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn copy_and_hash(reader: &mut impl Read, writer: &mut impl Write) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn effective_uid() -> Option<u32> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let uid_line = status.lines().find(|line| line.starts_with("Uid:"))?;
    uid_line.split_whitespace().nth(2)?.parse().ok()
}

fn truncate(value: &str, max_chars: usize) -> &str {
    value
        .char_indices()
        .nth(max_chars)
        .map_or(value, |(index, _)| &value[..index])
}

struct PrivateTempDir {
    path: PathBuf,
}

impl PrivateTempDir {
    fn create() -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("system clock error: {error}"))?
            .as_nanos();

        for _ in 0..100 {
            let count = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "dsweep-update-{}-{now}-{count}",
                std::process::id()
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!("cannot create temporary directory: {error}"));
                }
            }
        }
        Err("cannot allocate a unique temporary directory".to_string())
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn parses_newer_version_and_exact_assets() {
        let body = release_json(
            "v0.3.0",
            &["dsweep_0.3.0_amd64.deb", "dsweep_0.3.0_amd64.deb.sha256"],
        );

        let release = parse_latest_release("0.2.0", body.as_bytes())
            .expect("release parses")
            .expect("newer release exists");

        assert_eq!(release.version, "0.3.0");
        assert_eq!(release.tag, "v0.3.0");
        assert!(release.deb_url.ends_with("/dsweep_0.3.0_amd64.deb"));
    }

    #[test]
    fn ignores_equal_or_older_version() {
        let body = release_json(
            "v0.2.0",
            &["dsweep_0.2.0_amd64.deb", "dsweep_0.2.0_amd64.deb.sha256"],
        );

        assert_eq!(
            parse_latest_release("0.2.0", body.as_bytes()).expect("release parses"),
            None
        );
    }

    #[test]
    fn rejects_missing_or_wrong_architecture_assets() {
        let body = release_json(
            "v0.3.0",
            &["dsweep_0.3.0_arm64.deb", "dsweep_0.3.0_arm64.deb.sha256"],
        );

        let error = parse_latest_release("0.2.0", body.as_bytes()).expect_err("asset must fail");
        assert!(error.contains("dsweep_0.3.0_amd64.deb"));
    }

    #[test]
    fn parses_checksum_only_for_expected_file() {
        let filename = "dsweep_0.3.0_amd64.deb";
        assert_eq!(
            parse_checksum(&format!("{DIGEST}  {filename}\n"), filename).expect("valid checksum"),
            DIGEST
        );
        assert!(parse_checksum(&format!("{DIGEST}  other.deb\n"), filename).is_err());
        assert!(parse_checksum("not-a-digest  dsweep_0.3.0_amd64.deb", filename).is_err());
    }

    fn release_json(tag: &str, assets: &[&str]) -> String {
        let asset_json = assets
            .iter()
            .map(|name| {
                format!(
                    r#"{{"name":"{name}","browser_download_url":"{RELEASE_BASE}/{tag}/{name}"}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/doanhnguyen1311/d-sweep/releases/tag/{tag}","draft":false,"prerelease":false,"assets":[{asset_json}]}}"#
        )
    }
}
