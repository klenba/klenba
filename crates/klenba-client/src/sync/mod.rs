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
pub mod model;
pub mod plan;
pub mod prefetch;
pub mod pull;
pub mod run;
pub mod scan;
pub mod state;
pub mod status;
pub mod transfer;

use crate::config::{AccountConfig, Paths};
use crate::error::{Error, Result};

/// Removes this computer's sync state: the state database, the daemon's status and locks,
/// and the folder's `.klenba` work directory. Never the synced files. After signing in again, the next sync is a
/// first sync, which adopts identical files without transferring them.
pub fn forget(paths: &Paths, config: &AccountConfig) -> Result<()> {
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
