//! A consistent copy of the database, taken beside a running server.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use super::BackupError;
use crate::store::SqliteStore;

/// Where in the data directory the copy is written while it is taken.
pub const TEMP_FILE: &str = "backup.tmp";

/// Removes a file when dropped, whatever happened meanwhile.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The database in `data_dir` as of one moment, checked sound.
pub async fn copy_database(
    store: &SqliteStore,
    data_dir: &Path,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let temp = Removed(data_dir.join(TEMP_FILE));
    // Left over from a copy a crash interrupted.
    drop(Removed(temp.0.clone()));
    store.copy_to(&temp.0).await?;
    SqliteStore::check_file(&temp.0)
        .await
        .map_err(|e| BackupError::new(format!("the copy failed its check: {e}")))?;
    let bytes = std::fs::read(&temp.0)
        .map_err(|e| BackupError::new(format!("cannot read the copy: {e}")))?;
    Ok(Zeroizing::new(bytes))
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
        for leftover in [TEMP_FILE, "backup.tmp-wal", "backup.tmp-shm"] {
            assert!(
                !dir.path().join(leftover).exists(),
                "{leftover} left behind"
            );
        }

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
