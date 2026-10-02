//! Which folder is synced, and choosing it.

use std::path::{Path, PathBuf};

use super::state::{State, state_path};
use crate::config::{self, AccountConfig, Paths};
use crate::error::{Error, Result};

pub const DEFAULT_FOLDER: &str = "Klenba";

/// The synced folder: the one chosen with `klenba folder`, or `~/Klenba`.
pub fn folder_of(config: &AccountConfig) -> Result<PathBuf> {
    folder_in(
        config,
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from),
    )
}

fn folder_in(config: &AccountConfig, home: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(folder) = &config.folder {
        return Ok(folder.clone());
    }
    let home =
        home.ok_or_else(|| Error::other("cannot find your home directory (HOME is not set)"))?;
    Ok(home.join(DEFAULT_FOLDER))
}

/// Whether this computer has synced before (and so can no longer move its folder).
pub async fn has_synced(paths: &Paths) -> Result<bool> {
    let path = state_path(paths);
    if !path.exists() {
        return Ok(false);
    }
    let state = State::open(&path).await?;
    let synced = state.has_synced().await;
    state.close().await;
    synced
}

/// Chooses the folder to sync. Only before the first sync: moving a synced folder is not
/// supported.
pub async fn set_folder(paths: &Paths, folder: &Path) -> Result<PathBuf> {
    let mut account = config::require(paths)?;
    if has_synced(paths).await? {
        return Err(Error::usage(format!(
            "this computer already syncs {}; the folder cannot be changed after the first sync",
            folder_of(&account)?.display()
        )));
    }
    let absolute = if folder.is_absolute() {
        folder.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| Error::other(format!("cannot resolve {}: {e}", folder.display())))?
            .join(folder)
    };
    account.folder = Some(absolute.clone());
    config::save(paths, &account)?;
    Ok(absolute)
}

#[cfg(test)]
mod tests {
    use klenba_core::{NamespaceId, UserId};
    use klenba_protocol::DeviceId;

    use super::*;
    use crate::config::KeyStorage;

    fn account(folder: Option<&str>) -> AccountConfig {
        AccountConfig {
            server: "https://files.example.org".into(),
            username: "bob".into(),
            user_id: UserId::from_bytes([1; 16]),
            namespace_id: NamespaceId::from_bytes([2; 16]),
            device_id: DeviceId::from_bytes([3; 16]),
            key_storage: KeyStorage::Keychain,
            folder: folder.map(PathBuf::from),
            device_name: "laptop".into(),
            bundle_generation: 0,
        }
    }

    #[test]
    fn default_and_chosen_folders() {
        assert_eq!(
            folder_in(&account(None), Some("/home/bob".into())).unwrap(),
            PathBuf::from("/home/bob/Klenba")
        );
        assert_eq!(
            folder_in(&account(Some("/data/files")), None).unwrap(),
            PathBuf::from("/data/files")
        );
        assert!(folder_in(&account(None), None).is_err());
    }

    #[tokio::test]
    async fn the_folder_is_fixed_after_the_first_sync() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        config::save(&paths, &account(None)).unwrap();
        let chosen = set_folder(&paths, &dir.path().join("mine")).await.unwrap();
        assert_eq!(
            config::require(&paths).unwrap().folder,
            Some(chosen.clone())
        );
        assert!(
            set_folder(&paths, &dir.path().join("again")).await.is_ok(),
            "still before the first sync"
        );

        let state = State::open(&state_path(&paths)).await.unwrap();
        state.apply_page(&[], 5).await.unwrap();
        state.close().await;
        let err = set_folder(&paths, &dir.path().join("elsewhere"))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("cannot be changed after the first sync"),
            "{err}"
        );
        assert_eq!(
            config::require(&paths).unwrap().folder,
            Some(dir.path().join("again"))
        );
    }
}
