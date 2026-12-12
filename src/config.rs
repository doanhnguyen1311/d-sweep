use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const KEYRING_SERVICE: &str = "io.github.doanhnguyen1311.dsweep";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AiSettings {
    pub base_url: String,
    pub model: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4.1-mini".into(),
        }
    }
}

impl AiSettings {
    pub fn load() -> Result<Self, String> {
        load_from(&config_path()?)
    }

    pub fn save(&self) -> Result<(), String> {
        save_to(&config_path()?, self)
    }
}

pub fn set_api_key(base_url: &str, api_key: &str) -> Result<(), String> {
    if api_key.trim().is_empty() {
        return Err("API key cannot be empty".into());
    }
    keyring_entry(base_url)?
        .set_password(api_key)
        .map_err(|error| format!("cannot save API key in the OS keyring: {error}"))
}

pub fn get_api_key(base_url: &str) -> Result<Option<String>, String> {
    match keyring_entry(base_url)?.get_password() {
        Ok(api_key) => Ok(Some(api_key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("cannot read API key from the OS keyring: {error}")),
    }
}

pub fn delete_api_key(base_url: &str) -> Result<(), String> {
    match keyring_entry(base_url)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!(
            "cannot delete API key from the OS keyring: {error}"
        )),
    }
}

fn keyring_entry(base_url: &str) -> Result<keyring::Entry, String> {
    let user = keyring_user(base_url);
    keyring::Entry::new(KEYRING_SERVICE, &user)
        .map_err(|error| format!("cannot open the OS keyring: {error}"))
}

fn keyring_user(base_url: &str) -> String {
    let digest = Sha256::digest(base_url.trim().trim_end_matches('/').as_bytes());
    format!("api-key:{digest:x}")
}

fn config_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .map(|home| home.join(".config"))
        })
        .ok_or_else(|| "cannot locate the user configuration directory".to_string())?;
    Ok(base.join("dsweep/ai.json"))
}

fn load_from(path: &Path) -> Result<AiSettings, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(AiSettings::default()),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid {}: {error}", path.display()))
}

fn save_to(path: &Path, settings: &AiSettings) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid configuration path: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("cannot secure {}: {error}", parent.display()))?;

    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| format!("cannot encode AI settings: {error}"))?;
    let temp = temporary_path(path);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
        file.write_all(&bytes)
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("cannot write {}: {error}", temp.display()))?;
        fs::rename(&temp, path)
            .map_err(|error| format!("cannot replace {}: {error}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("cannot secure {}: {error}", path.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn temporary_path(path: &Path) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("ai.json");
    path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), nonce))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "dsweep-config-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock after epoch")
                    .as_nanos()
            ));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn config_roundtrip_is_private_and_contains_no_secret() {
        let dir = TestDir::new();
        let path = dir.0.join("nested/ai.json");
        let settings = AiSettings {
            base_url: "http://localhost:11434/v1".into(),
            model: "local-model".into(),
        };

        save_to(&path, &settings).expect("save settings");

        assert_eq!(load_from(&path).expect("load settings"), settings);
        assert_eq!(
            fs::metadata(&path)
                .expect("config metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().expect("config parent"))
                .expect("config directory metadata")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let stored = fs::read_to_string(path).expect("read settings");
        assert!(!stored.contains("api_key"));
    }

    #[test]
    fn missing_config_uses_defaults() {
        let dir = TestDir::new();
        assert_eq!(
            load_from(&dir.0.join("missing.json")).expect("default settings"),
            AiSettings::default()
        );
    }

    #[test]
    fn keyring_credentials_are_bound_to_provider() {
        assert_eq!(
            keyring_user("https://api.openai.com/v1"),
            keyring_user(" https://api.openai.com/v1/ ")
        );
        assert_ne!(
            keyring_user("https://api.openai.com/v1"),
            keyring_user("https://proxy.example/v1")
        );
    }
}
