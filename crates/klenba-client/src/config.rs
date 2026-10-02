//! Where the client keeps things, and the account's configuration file.
//!
//! ```text
//! Linux   $XDG_CONFIG_HOME/klenba/config.toml   (default ~/.config/klenba)
//!         $XDG_DATA_HOME/klenba/key             (default ~/.local/share/klenba; opt-in)
//! macOS   ~/Library/Application Support/klenba/{config.toml, key}
//! ```
//!
//! `KLENBA_HOME` puts both in one directory, which tests use.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use klenba_core::{NamespaceId, UserId};
use klenba_protocol::DeviceId;
use klenba_protocol::codec::hex;
use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorKind, Result};

const CONFIG_FILE: &str = "config.toml";
const KEY_FILE: &str = "key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    /// From the environment, or `get` for tests.
    pub fn resolve(get: impl Fn(&str) -> Option<OsString>) -> Result<Paths> {
        let non_empty = |name: &str| get(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        if let Some(home) = non_empty("KLENBA_HOME") {
            return Ok(Paths {
                config_dir: home.clone(),
                data_dir: home,
            });
        }
        let home = non_empty("HOME")
            .ok_or_else(|| Error::other("cannot find your home directory (HOME is not set)"))?;
        if cfg!(target_os = "macos") {
            let dir = home.join("Library/Application Support/klenba");
            return Ok(Paths {
                config_dir: dir.clone(),
                data_dir: dir,
            });
        }
        Ok(Paths {
            config_dir: non_empty("XDG_CONFIG_HOME")
                .unwrap_or_else(|| home.join(".config"))
                .join("klenba"),
            data_dir: non_empty("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local/share"))
                .join("klenba"),
        })
    }

    pub fn from_env() -> Result<Paths> {
        Paths::resolve(|name| std::env::var_os(name))
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join(CONFIG_FILE)
    }

    pub fn key_file(&self) -> PathBuf {
        self.data_dir.join(KEY_FILE)
    }
}

/// Where this device's secrets are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyStorage {
    Keychain,
    KeyFile,
}

/// The one account on this computer. Holds no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub server: String,
    pub username: String,
    #[serde(with = "hex")]
    pub user_id: UserId,
    #[serde(with = "hex")]
    pub namespace_id: NamespaceId,
    #[serde(with = "hex")]
    pub device_id: DeviceId,
    pub key_storage: KeyStorage,
    /// The synced folder, when chosen with `klenba folder`; `~/Klenba` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// This computer's name, for conflicted copies.
    #[serde(default)]
    pub device_name: String,
    /// The highest key-bundle generation this computer has unlocked: an older bundle from
    /// the server is refused, as it would undo a password or recovery-key change.
    #[serde(default)]
    pub bundle_generation: u64,
}

impl AccountConfig {
    /// The name of this account's keychain item: `<username>@<server host>`.
    pub fn keychain_account(&self) -> String {
        keychain_account(&self.username, &self.server)
    }
}

pub fn keychain_account(username: &str, server: &str) -> String {
    let host = url::Url::parse(server)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| match u.port() {
                Some(port) => format!("{h}:{port}"),
                None => h.to_owned(),
            })
        })
        .unwrap_or_else(|| server.to_owned());
    format!("{username}@{host}")
}

fn io_error(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::other(format!("cannot {what} {}: {e}", path.display()))
}

pub fn load(paths: &Paths) -> Result<Option<AccountConfig>> {
    let path = paths.config_file();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error("read", &path, e)),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| Error::other(format!("{} is damaged: {}", path.display(), e.message())))
}

/// The configured account, or the not-signed-in error.
pub fn require(paths: &Paths) -> Result<AccountConfig> {
    load(paths)?.ok_or_else(|| {
        Error::new(
            ErrorKind::NotSignedIn,
            "not signed in on this computer; run `klenba signup` or `klenba login`",
        )
    })
}

/// Fails if an account is already configured: one account per computer user.
pub fn require_none(paths: &Paths) -> Result<()> {
    match load(paths)? {
        Some(existing) => Err(Error::new(
            ErrorKind::AlreadySignedIn,
            format!(
                "already signed in as {} on {}; run `klenba logout` first",
                existing.username, existing.server
            ),
        )),
        None => Ok(()),
    }
}

/// Writes the config atomically: a temporary file, then a rename.
pub fn save(paths: &Paths, config: &AccountConfig) -> Result<()> {
    let path = paths.config_file();
    std::fs::create_dir_all(&paths.config_dir)
        .map_err(|e| io_error("create", &paths.config_dir, e))?;
    let text = toml::to_string(config)
        .map_err(|e| Error::other(format!("cannot write the config: {e}")))?;
    write_atomically(&path, text.as_bytes(), 0o600)
}

pub fn remove(paths: &Paths) -> Result<()> {
    let path = paths.config_file();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error("remove", &path, e)),
    }
}

/// Writes `bytes` to a temporary file beside `path` with `mode`, fsyncs it, then renames
/// it over `path`, so readers see the old contents or the new, never a mix.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().expect("files live in a directory");
    let temp = dir.join(format!(
        ".{}.tmp",
        path.file_name().expect("a file name").to_string_lossy()
    ));
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options
        .open(&temp)
        .map_err(|e| io_error("create", &temp, e))?;
    std::io::Write::write_all(&mut file, bytes).map_err(|e| io_error("write", &temp, e))?;
    file.sync_all().map_err(|e| io_error("write", &temp, e))?;
    std::fs::rename(&temp, path).map_err(|e| io_error("replace", path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn platform_paths() {
        let paths = Paths::resolve(env(&[("HOME", "/home/bob")])).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(
                paths.config_dir,
                PathBuf::from("/home/bob/Library/Application Support/klenba")
            );
            assert_eq!(paths.data_dir, paths.config_dir);
        } else {
            assert_eq!(paths.config_dir, PathBuf::from("/home/bob/.config/klenba"));
            assert_eq!(
                paths.data_dir,
                PathBuf::from("/home/bob/.local/share/klenba")
            );
            let xdg = Paths::resolve(env(&[
                ("HOME", "/h"),
                ("XDG_CONFIG_HOME", "/c"),
                ("XDG_DATA_HOME", "/d"),
            ]))
            .unwrap();
            assert_eq!(
                (xdg.config_dir, xdg.data_dir),
                (PathBuf::from("/c/klenba"), PathBuf::from("/d/klenba"))
            );
        }
        let home = Paths::resolve(env(&[("HOME", "/h"), ("KLENBA_HOME", "/tmp/k")])).unwrap();
        assert_eq!(home.config_file(), PathBuf::from("/tmp/k/config.toml"));
        assert_eq!(home.key_file(), PathBuf::from("/tmp/k/key"));
        assert!(Paths::resolve(env(&[])).is_err());
    }

    fn sample() -> AccountConfig {
        AccountConfig {
            server: "https://files.example.org".into(),
            username: "bob".into(),
            user_id: UserId::from_bytes([1; 16]),
            namespace_id: NamespaceId::from_bytes([2; 16]),
            device_id: DeviceId::from_bytes([3; 16]),
            key_storage: KeyStorage::Keychain,
            folder: None,
            device_name: "laptop".into(),
            bundle_generation: 0,
        }
    }

    #[test]
    fn round_trip_and_one_account() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        assert_eq!(load(&paths).unwrap(), None);
        require_none(&paths).unwrap();
        assert_eq!(require(&paths).unwrap_err().kind, ErrorKind::NotSignedIn);
        save(&paths, &sample()).unwrap();
        assert_eq!(load(&paths).unwrap(), Some(sample()));
        let err = require_none(&paths).unwrap_err();
        assert_eq!(err.kind, ErrorKind::AlreadySignedIn);
        assert_eq!(
            err.to_string(),
            "already signed in as bob on https://files.example.org; run `klenba logout` first"
        );
        let text = std::fs::read_to_string(paths.config_file()).unwrap();
        assert!(text.contains("key_storage = \"keychain\""), "{text}");
        remove(&paths).unwrap();
        remove(&paths).unwrap();
        assert_eq!(load(&paths).unwrap(), None);
    }

    #[test]
    fn keychain_account_names() {
        assert_eq!(
            keychain_account("bob", "https://files.example.org"),
            "bob@files.example.org"
        );
        assert_eq!(
            keychain_account("bob", "http://localhost:8080"),
            "bob@localhost:8080"
        );
    }
}
