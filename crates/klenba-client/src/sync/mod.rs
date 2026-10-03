//! `klenba sync`: bring the folder and the server into agreement, once.
//!
//! ```text
//! unlock -> pull -> scan -> plan -> guard -> apply -> report
//! ```
//!
//! `plan` and the guard are pure: every decision about what changed where, conflicts
//! and deletions is made there, over plain data, so it can be tested exhaustively.
//! `pull`, `scan` and `apply` are the edges that touch the server and the disk.

pub mod apply;
pub mod folder;
pub mod lock;
pub mod meter;
pub mod model;
pub mod plan;
pub mod prefetch;
pub mod pull;
pub mod run;
pub mod scan;
pub mod skipped;
pub mod state;
pub mod status;
pub mod transfer;

use std::path::{Path, PathBuf};

use crate::config::{AccountConfig, Paths};
use crate::error::{Error, ErrorKind, Result};

/// What an interrupted sync left moved aside in the folder's `.klenba`, each item by where
/// it is: empty when nothing is.
pub fn parked(folder: &Path) -> Vec<PathBuf> {
    let tmp = folder.join(scan::WORK_DIR).join("tmp");
    let mut found = Vec::new();
    for slot in std::fs::read_dir(&tmp).into_iter().flatten().flatten() {
        if apply::is_stash_slot(&slot.file_name().to_string_lossy()) {
            let inside = std::fs::read_dir(slot.path())
                .into_iter()
                .flatten()
                .flatten();
            found.extend(inside.map(|item| item.path()));
        }
    }
    found.sort();
    found
}

/// Puts back what an interrupted sync parked in the folder's `.klenba`, as the next sync
/// would, on this computer alone. Answers where anything that cannot go back is, any
/// parked item the sync state has no record of among them.
pub async fn put_back_parked(paths: &Paths, config: &AccountConfig) -> Result<Vec<String>> {
    let Ok(folder) = folder::folder_of(config) else {
        return Ok(Vec::new());
    };
    let db = state::state_path(paths);
    if db.exists() {
        let state = state::State::open(&db).await?;
        let recovered = async {
            let mut synced = state.synced().await?;
            apply::recover(&folder, &state, &mut synced).await
        }
        .await;
        state.close().await;
        let stuck = recovered?;
        if !stuck.is_empty() {
            return Ok(stuck);
        }
    }
    Ok(parked(&folder)
        .iter()
        .map(|p| p.display().to_string())
        .collect())
}

/// Removes this computer's sync state: the state database, the daemon's status and locks,
/// and the folder's `.klenba` work directory. Never the synced files. After signing in again, the next sync is a
/// first sync, which adopts identical files without transferring them.
pub fn forget(paths: &Paths, config: &AccountConfig) -> Result<()> {
    // Never an item a sync moved aside: refused before anything is removed.
    if let Ok(folder) = folder::folder_of(config) {
        let parked = parked(&folder);
        if !parked.is_empty() {
            let list: Vec<String> = parked.iter().map(|p| p.display().to_string()).collect();
            return Err(Error::new(
                ErrorKind::Folder,
                format!(
                    "an earlier sync left {} moved aside; move it back into the folder, then \
                     try again",
                    list.join(", ")
                ),
            ));
        }
    }
    let db = state::state_path(paths);
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.clone().into_os_string();
        name.push(suffix);
        match std::fs::remove_file(&name) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::other(format!("cannot remove {}: {e}", db.display())));
            }
            _ => {}
        }
    }
    for file in [
        status::status_path(paths),
        lock::daemon_lock_path(paths),
        lock::sync_lock_path(paths),
    ] {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::other(format!(
                    "cannot remove {}: {e}",
                    file.display()
                )));
            }
            _ => {}
        }
    }
    if let Ok(folder) = folder::folder_of(config) {
        let work = folder.join(scan::WORK_DIR);
        match std::fs::remove_dir_all(&work) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::other(format!(
                    "cannot remove {}: {e}",
                    work.display()
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use klenba_core::keys::{Argon2Params, NamespaceKeys, create_account};
    use klenba_core::{NamespaceId, UserId};

    /// Real namespace keys, from a throwaway account.
    pub fn test_keys() -> NamespaceKeys {
        let ns = NamespaceId::random();
        let account = create_account(UserId::random(), ns, "pw", Argon2Params::MINIMUM).unwrap();
        let master = account
            .bundle
            .unlock_with_recovery_key(&account.recovery_key)
            .unwrap();
        account.bundle.namespace_key(&master, ns).unwrap().subkeys()
    }
}
