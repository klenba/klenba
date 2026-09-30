//! `klenba-server admin move-chunks`: moving a server's chunks from its data directory to
//! a bucket, with the server stopped.
//!
//! Every chunk is copied under the name `<chunk id>.moved`, and each copy's size checked.
//! Only then does the database switch to the bucket, in one transaction: an interrupted
//! move leaves a server that starts on its data directory as before, and running the move
//! again overwrites the same objects instead of adding copies. The chunk files stay.

use std::fmt;
use std::path::Path;

use klenba_core::{ChunkId, NamespaceId};

use crate::blob::{BlobName, BlobStore, Blobs, S3BlobStore};
use crate::config::{ChunkStore, S3Settings};
use crate::datadir::{self, DataDirError};
use crate::store::{Store, StoreError, StoreTx};

/// The name every moved chunk has in the bucket.
pub const MOVED: &str = "moved";

/// Chunks read from the database at a time.
const PAGE: u32 = 500;

#[derive(Debug)]
pub enum MoveError {
    DataDir(DataDirError),
    /// The database already records a bucket.
    AlreadyMoved(String),
    /// A chunk has a row but no bytes on disk.
    Missing(NamespaceId, ChunkId),
    /// A copy in the bucket is not the size the chunk is.
    Unchecked(NamespaceId, ChunkId),
    Io(std::io::Error),
    /// Stopped on purpose, for tests of an interrupted move.
    Stopped,
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MoveError::DataDir(e) => write!(f, "{e}"),
            MoveError::AlreadyMoved(store) => write!(
                f,
                "the chunks are already in the bucket {}; nothing to move",
                store.trim_start_matches("s3:")
            ),
            MoveError::Missing(ns, id) => write!(
                f,
                "chunk {id} in namespace {ns} has no bytes in the data directory; nothing was \
                 switched to the bucket"
            ),
            MoveError::Unchecked(ns, id) => write!(
                f,
                "the bucket's copy of chunk {id} in namespace {ns} is not the right size; \
                 nothing was switched to the bucket"
            ),
            MoveError::Io(e) => write!(
                f,
                "{e}; nothing was switched to the bucket, so run the move again"
            ),
            MoveError::Stopped => write!(f, "stopped"),
        }
    }
}

impl std::error::Error for MoveError {}

impl From<DataDirError> for MoveError {
    fn from(e: DataDirError) -> Self {
        MoveError::DataDir(e)
    }
}

impl From<StoreError> for MoveError {
    fn from(e: StoreError) -> Self {
        MoveError::DataDir(DataDirError::Store(e))
    }
}

impl From<std::io::Error> for MoveError {
    fn from(e: std::io::Error) -> Self {
        MoveError::Io(e)
    }
}

/// Moves every chunk in the data directory `dir` to `bucket`, then switches the server to
/// the bucket. `progress` hears how many are copied, every 100. Returns how many moved.
pub async fn move_chunks(
    dir: &Path,
    bucket: &S3Settings,
    progress: &mut dyn FnMut(usize),
) -> Result<usize, MoveError> {
    move_until(dir, bucket, progress, None).await
}

/// The same, stopping after copying `stop_after` chunks, as an interruption would.
pub(crate) async fn move_until(
    dir: &Path,
    bucket: &S3Settings,
    progress: &mut dyn FnMut(usize),
    stop_after: Option<usize>,
) -> Result<usize, MoveError> {
    let _lock = datadir::lock(dir)?;
    let data = match datadir::open(dir, &ChunkStore::Disk).await {
        Err(DataDirError::WrongStore { recorded, .. }) => {
            return Err(MoveError::AlreadyMoved(recorded));
        }
        opened => opened?,
    };
    let Blobs::Disk(disk) = &data.blobs else {
        unreachable!("opened on disk")
    };
    let s3 = S3BlobStore::new(bucket)?;
    let moved = BlobName::Suffix(MOVED.to_owned());

    let mut copied = 0;
    let mut after = None;
    loop {
        let page = data
            .store
            .begin_read()
            .await?
            .chunks_after(after, PAGE)
            .await?;
        let Some(&(ns, id, _, _)) = page.last() else {
            break;
        };
        after = Some((ns, id));
        for (ns, id, size, name) in page {
            if stop_after == Some(copied) {
                return Err(MoveError::Stopped);
            }
            let bytes = disk
                .get(ns, id, &name)
                .await?
                .ok_or(MoveError::Missing(ns, id))?;
            s3.put_as(ns, id, &moved, bytes).await?;
            if s3.size_of(ns, id, &moved).await? != Some(size) {
                return Err(MoveError::Unchecked(ns, id));
            }
            copied += 1;
            if copied % 100 == 0 {
                progress(copied);
            }
        }
    }

    // Everything is in the bucket: switch in one step.
    let mut tx = data.store.begin_write(None).await?;
    tx.set_every_chunk_name(&moved).await?;
    tx.set_server_meta("chunk_store", &ChunkStore::S3(bucket.clone()).identity())
        .await?;
    tx.commit().await?;
    drop(tx);
    data.store.close().await;
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use klenba_core::envelope::{ALG_XCHACHA20_POLY1305, OVERHEAD, VERSION_1};

    use super::*;
    use crate::blob::DiskBlobStore;
    use crate::chunks::{download, upload};
    use crate::datadir::{CHUNKS_DIR, DataDir};
    use crate::store::UserRow;
    use crate::store::conformance::user_with_namespace;
    use crate::testing::TestBucket;

    fn body(n: u8) -> Vec<u8> {
        let mut bytes = vec![VERSION_1, ALG_XCHACHA20_POLY1305];
        bytes.resize(OVERHEAD + 10 + usize::from(n), n);
        bytes
    }

    fn chunk(n: u8) -> ChunkId {
        ChunkId::from_bytes([n; 32])
    }

    /// A data directory on disk with `count` chunks, one of them stored before names.
    async fn server_with_chunks(count: u8) -> (tempfile::TempDir, UserRow, NamespaceId) {
        let dir = tempfile::tempdir().unwrap();
        datadir::init(dir.path()).await.unwrap();
        let data = datadir::open(dir.path(), &ChunkStore::Disk).await.unwrap();
        let (user_id, ns) = user_with_namespace(&data.store, 1).await;
        let user = data
            .store
            .begin_read()
            .await
            .unwrap()
            .user(user_id)
            .await
            .unwrap()
            .unwrap();
        for n in 1..count {
            upload(&data.store, &data.blobs, &user, ns, chunk(n), body(n), 0)
                .await
                .unwrap();
        }
        // One from before names: its file at the old path, its row with no name.
        let old = dir
            .path()
            .join(CHUNKS_DIR)
            .join(ns.to_hex())
            .join(&chunk(count).to_hex()[..2])
            .join(chunk(count).to_hex());
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, body(count)).unwrap();
        let mut tx = data.store.begin_write(Some(ns)).await.unwrap();
        tx.insert_chunk(
            ns,
            chunk(count),
            body(count).len() as u64,
            0,
            &BlobName::Old,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        data.store.close().await;
        (dir, user, ns)
    }

    async fn serves_everything(data: &DataDir, user: &UserRow, ns: NamespaceId, count: u8) {
        for n in 1..=count {
            let back = download(&data.store, &data.blobs, user, ns, chunk(n))
                .await
                .unwrap();
            assert_eq!(back, body(n), "chunk {n}");
        }
    }

    #[tokio::test]
    async fn a_move() {
        let (dir, user, ns) = server_with_chunks(5).await;
        let bucket = TestBucket::start().await;
        let moved = move_chunks(dir.path(), &bucket.settings(), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(moved, 5);
        assert_eq!(bucket.keys().len(), 5);

        let data = datadir::open(dir.path(), &ChunkStore::S3(bucket.settings()))
            .await
            .unwrap();
        assert!(matches!(data.blobs, Blobs::S3(_)));
        serves_everything(&data, &user, ns, 5).await;
        let local = DiskBlobStore::new(dir.path().join(CHUNKS_DIR));
        assert_eq!(local.list().await.unwrap().len(), 5, "the chunk files stay");
        data.store.close().await;

        let again = move_chunks(dir.path(), &bucket.settings(), &mut |_| {}).await;
        assert!(
            matches!(again, Err(MoveError::AlreadyMoved(_))),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn an_interrupted_move() {
        let (dir, user, ns) = server_with_chunks(5).await;
        let bucket = TestBucket::start().await;
        let stopped = move_until(dir.path(), &bucket.settings(), &mut |_| {}, Some(2)).await;
        assert!(matches!(stopped, Err(MoveError::Stopped)));
        assert_eq!(bucket.keys().len(), 2);

        // Still on disk, as before the move.
        let data = datadir::open(dir.path(), &ChunkStore::Disk).await.unwrap();
        serves_everything(&data, &user, ns, 5).await;
        data.store.close().await;

        // Running it again completes it, with no extra copies.
        assert_eq!(
            move_chunks(dir.path(), &bucket.settings(), &mut |_| {})
                .await
                .unwrap(),
            5
        );
        assert_eq!(bucket.keys().len(), 5);
        let data = datadir::open(dir.path(), &ChunkStore::S3(bucket.settings()))
            .await
            .unwrap();
        serves_everything(&data, &user, ns, 5).await;
    }

    #[tokio::test]
    async fn not_while_the_server_runs() {
        let (dir, _, _) = server_with_chunks(2).await;
        let bucket = TestBucket::start().await;
        let serving = datadir::lock(dir.path()).unwrap();
        let err = move_chunks(dir.path(), &bucket.settings(), &mut |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stop it first"), "{err}");
        assert!(bucket.keys().is_empty(), "nothing copied");
        drop(serving);
    }

    #[tokio::test]
    async fn progress_every_hundred() {
        let (dir, _, _) = server_with_chunks(250).await;
        let bucket = TestBucket::start().await;
        let mut heard = Vec::new();
        move_chunks(dir.path(), &bucket.settings(), &mut |n| heard.push(n))
            .await
            .unwrap();
        assert_eq!(heard, vec![100, 200]);
    }
}
