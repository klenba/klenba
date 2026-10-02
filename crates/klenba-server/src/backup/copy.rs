//! A consistent copy of the database, taken beside a running server.

use std::path::{Path, PathBuf};
use std::time::Duration;

use zeroize::Zeroizing;

use super::BackupError;
use crate::store::SqliteStore;

/// The directory in the data directory where copies are written while they are taken.
/// Each copy has a name of its own, so the server's hourly backup and an owner's
/// `klenba-server admin backup` never touch each other's.
pub const TEMP_DIR: &str = "backup-tmp";

/// A copy older than this was left by a backup a crash interrupted.
const LEFTOVER_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Removes a copy, and the files SQLite may write beside it, when dropped, whatever
/// happened meanwhile.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The database in `data_dir` as of one moment, checked sound.
pub async fn copy_database(
    store: &SqliteStore,
    data_dir: &Path,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let dir = data_dir.join(TEMP_DIR);
    let cannot = |e: std::io::Error| BackupError::new(format!("cannot write the copy: {e}"));
    std::fs::create_dir_all(&dir).map_err(cannot)?;
    remove_leftovers(&dir);
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|e| cannot(std::io::Error::other(e)))?;
    let file: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let temp = Removed(dir.join(format!("{file}.db")));
    store.copy_to(&temp.0).await?;
    SqliteStore::check_file(&temp.0)
        .await
        .map_err(|e| BackupError::new(format!("the copy failed its check: {e}")))?;
    let bytes = tokio::fs::read(&temp.0)
        .await
        .map_err(|e| BackupError::new(format!("cannot read the copy: {e}")))?;
    Ok(Zeroizing::new(bytes))
}

/// Removes the copies in `dir` a crash left: those not touched for a day. A copy being
/// taken now is younger.
fn remove_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > LEFTOVER_AFTER);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use klenba_core::EntryId;
    use klenba_core::metadata::EntryKind;
    use klenba_protocol::{DeviceId, Op};

    use super::*;
    use crate::blob::{Blobs, DiskBlobStore};
    use crate::http::AppState;
    use crate::store::sqlite::tests::temp_store;
    use crate::store::{NamespaceStore, NamespaceTx};
    use klenba_rules::conformance::user_with_namespace;

    fn create(n: u32) -> Op {
        let mut entry = [0u8; 16];
        entry[..4].copy_from_slice(&n.to_be_bytes());
        entry[15] = 1;
        let mut name = [0u8; 32];
        name[..4].copy_from_slice(&n.to_be_bytes());
        Op::Create {
            entry_id: EntryId::from_bytes(entry),
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: klenba_core::NameTag::from_bytes(name),
            encrypted_metadata: vec![1],
            chunks: vec![],
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_copy_while_commits_run() {
        let (store, dir) = temp_store().await;
        let (_, ns) = user_with_namespace(&store, 1).await;
        let blobs = Blobs::Disk(DiskBlobStore::new(dir.path().join("chunks")));
        let state = AppState::for_tests(store.clone(), blobs);
        let committer = {
            let namespace = state.namespace(ns);
            tokio::spawn(async move {
                for n in 0..400 {
                    namespace
                        .commit(DeviceId::from_bytes([1; 16]), &[create(n)], 0)
                        .await
                        .unwrap();
                }
            })
        };
        // Copy once commits are under way: however long the first one takes to land.
        let started = std::time::Instant::now();
        let mut before = 0;
        while before == 0 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "no commit landed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            before = state.namespace(ns).seq().await.unwrap();
        }
        let bytes = copy_database(&store, dir.path()).await.unwrap();
        committer.await.unwrap();
        let left: Vec<_> = std::fs::read_dir(dir.path().join(TEMP_DIR))
            .unwrap()
            .collect();
        assert!(left.is_empty(), "{left:?} left behind");

        // The copy is a database of its own, with everything committed before it began.
        let copy = dir.path().join("copy.db");
        std::fs::write(&copy, &*bytes).unwrap();
        SqliteStore::check_file(&copy).await.unwrap();
        let copied = SqliteStore::open(&copy, false).await.unwrap();
        let seq = copied
            .read_namespace(ns)
            .await
            .unwrap()
            .seq()
            .await
            .unwrap();
        assert!(before > 0 && seq >= before, "{seq} of at least {before}");
        let entries = copied
            .read_namespace(ns)
            .await
            .unwrap()
            .changed_entries(0, 1000)
            .await
            .unwrap();
        assert_eq!(entries.len() as u64, seq, "whole commits only");
    }

    /// The hourly backup and an owner's `admin backup` at the same moment: each copy has
    /// its own file, so both succeed. A crash's leftover is removed; a copy being taken is
    /// not.
    #[tokio::test]
    async fn copies_at_once_and_leftovers() {
        let (store, dir) = temp_store().await;
        let temps = dir.path().join(TEMP_DIR);
        std::fs::create_dir_all(&temps).unwrap();
        let stale = temps.join("0000000000000000.db");
        let fresh = temps.join("1111111111111111.db");
        for path in [&stale, &fresh] {
            std::fs::write(path, b"partial").unwrap();
        }
        let day_ago = std::time::SystemTime::now() - LEFTOVER_AFTER - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(day_ago)
            .unwrap();

        let (one, two) = tokio::join!(
            copy_database(&store, dir.path()),
            copy_database(&store, dir.path())
        );
        assert_eq!(*one.unwrap(), *two.unwrap());
        assert!(!stale.exists(), "a crash's leftover is removed");
        assert!(fresh.exists(), "a copy that may be under way is not");
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_klenba_database() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.db");
        let plain = SqliteStore::open(&other, true).await.unwrap();
        plain.close().await;
        let err = SqliteStore::check_file(&other).await.unwrap_err();
        assert!(err.to_string().contains("not a klenba database"), "{err}");
        std::fs::write(dir.path().join("junk.db"), b"not sqlite at all, not at all").unwrap();
        assert!(
            SqliteStore::check_file(&dir.path().join("junk.db"))
                .await
                .is_err()
        );
    }
}
