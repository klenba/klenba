//! The data directory: `klenba.db`, `server.key` and `chunks/`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::blob::Blobs;
use crate::config::ChunkStore;
use crate::store::{SqliteStore, StoreError};

pub const DATABASE_FILE: &str = "klenba.db";
pub const SECRET_FILE: &str = "server.key";
pub const CHUNKS_DIR: &str = "chunks";
/// Held by `serve` while it runs, and by `admin move-chunks`, so the two never overlap.
pub const LOCK_FILE: &str = "server.lock";

#[derive(Debug)]
pub enum DataDirError {
    /// `serve` or an admin command ran before `init`.
    NotInitialized(PathBuf),
    Io(io::Error),
    Store(StoreError),
    /// `serve` or `admin move-chunks` is already using the data directory.
    InUse(PathBuf),
    /// The chunks are in one store and the settings name another.
    WrongStore {
        recorded: String,
        configured: String,
    },
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataDirError::NotInitialized(dir) => write!(
                f,
                "{} is not an initialized klenba data directory; run `klenba-server init` first",
                dir.display()
            ),
            DataDirError::Io(e) => write!(f, "data directory: {e}"),
            DataDirError::InUse(dir) => write!(
                f,
                "{} is in use by a running klenba-server (serving, or moving chunks); stop it first",
                dir.display()
            ),
            DataDirError::Store(e) => write!(f, "{e}"),
            DataDirError::WrongStore {
                recorded,
                configured,
            } => {
                if recorded == "disk" {
                    write!(
                        f,
                        "the chunks are in the data directory, but chunk_store is `s3`; run \
                         `klenba-server admin move-chunks` to move them to the bucket, or set \
                         chunk_store = \"disk\""
                    )
                } else if configured == "disk" {
                    write!(
                        f,
                        "the chunks are in the bucket {}, but chunk_store is `disk`; set the S3 \
                         settings for that bucket",
                        &recorded["s3:".len()..]
                    )
                } else {
                    write!(
                        f,
                        "the chunks are in the bucket {}, but the settings name {}",
                        &recorded["s3:".len()..],
                        &configured["s3:".len()..]
                    )
                }
            }
        }
    }
}

impl std::error::Error for DataDirError {}

impl From<io::Error> for DataDirError {
    fn from(e: io::Error) -> Self {
        DataDirError::Io(e)
    }
}

impl From<StoreError> for DataDirError {
    fn from(e: StoreError) -> Self {
        DataDirError::Store(e)
    }
}

/// An opened data directory.
pub struct DataDir {
    pub store: SqliteStore,
    pub blobs: Blobs,
    /// Keys the fake prelogin salts. Never leaves the server.
    pub secret: [u8; 32],
}

/// The data directory's lock, released when dropped.
pub struct ServerLock {
    _file: std::fs::File,
}

/// Takes the data directory's lock: `serve` holds it for as long as it runs, and
/// `admin move-chunks` while it moves.
pub fn lock(dir: &Path) -> Result<ServerLock, DataDirError> {
    if !dir.join(DATABASE_FILE).is_file() {
        return Err(DataDirError::NotInitialized(dir.to_path_buf()));
    }
    take_lock(dir)
}

/// Takes the lock of a data directory that may be empty or missing, creating it: a
/// restore can rebuild a server from nothing.
pub fn lock_to_restore(dir: &Path) -> Result<ServerLock, DataDirError> {
    std::fs::create_dir_all(dir)?;
    take_lock(dir)
}

fn take_lock(dir: &Path) -> Result<ServerLock, DataDirError> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(ServerLock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => Err(DataDirError::InUse(dir.to_path_buf())),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Whether `init` created a new data directory or found an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitOutcome {
    Created,
    AlreadyInitialized,
}

/// Creates the data directory, database and server secret. Safe to run again: an
/// existing secret and database are kept, and only missing migrations are applied.
pub async fn init(dir: &Path) -> Result<InitOutcome, DataDirError> {
    std::fs::create_dir_all(dir.join(CHUNKS_DIR))?;
    let secret_path = dir.join(SECRET_FILE);
    let outcome = if secret_path.exists() {
        InitOutcome::AlreadyInitialized
    } else {
        write_secret(&secret_path)?;
        InitOutcome::Created
    };
    let store = SqliteStore::open(&dir.join(DATABASE_FILE), true).await?;
    store.migrate().await?;
    store.close().await;
    Ok(outcome)
}

fn write_secret(path: &Path) -> io::Result<()> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    io::Write::write_all(&mut file, &secret)?;
    file.sync_all()
}

/// Opens an initialized data directory, applies any pending migrations, and checks that
/// `chunk_store` is where the chunks are. A server with no chunks yet records whichever
/// store is configured.
pub async fn open(dir: &Path, chunk_store: &ChunkStore) -> Result<DataDir, DataDirError> {
    let database = dir.join(DATABASE_FILE);
    let secret_path = dir.join(SECRET_FILE);
    if !database.is_file() || !secret_path.is_file() {
        return Err(DataDirError::NotInitialized(dir.to_path_buf()));
    }
    let secret: [u8; 32] = std::fs::read(&secret_path)?
        .try_into()
        .map_err(|_| io::Error::other(format!("{} is not 32 bytes", secret_path.display())))?;
    let store = SqliteStore::open(&database, false).await?;
    store.migrate().await?;
    check_store(&store, chunk_store).await?;
    Ok(DataDir {
        store,
        blobs: Blobs::open(chunk_store, &dir.join(CHUNKS_DIR))?,
        secret,
    })
}

async fn check_store(store: &SqliteStore, chunk_store: &ChunkStore) -> Result<(), DataDirError> {
    let configured = chunk_store.identity();
    let mut tx = store.begin_write().await?;
    let recorded = tx
        .server_meta("chunk_store")
        .await?
        .unwrap_or_else(|| "disk".to_owned());
    if recorded == configured {
        return Ok(());
    }
    if tx.has_chunks().await? {
        return Err(DataDirError::WrongStore {
            recorded,
            configured,
        });
    }
    tx.set_server_meta("chunk_store", &configured).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NamespaceStore, NamespaceTx};

    #[tokio::test]
    async fn fresh_init_creates_everything() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        assert_eq!(init(&data).await.unwrap(), InitOutcome::Created);
        assert!(data.join(DATABASE_FILE).is_file());
        assert!(data.join(CHUNKS_DIR).is_dir());
        let secret = std::fs::read(data.join(SECRET_FILE)).unwrap();
        assert_eq!(secret.len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(data.join(SECRET_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        open(&data, &ChunkStore::Disk).await.unwrap();
    }

    #[tokio::test]
    async fn running_init_again_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).await.unwrap();
        let secret = std::fs::read(dir.path().join(SECRET_FILE)).unwrap();
        let opened = open(dir.path(), &ChunkStore::Disk).await.unwrap();
        let mut tx = crate::store::AccountStore::write_accounts(&opened.store)
            .await
            .unwrap();
        crate::store::AccountTx::insert_namespace(
            &mut tx,
            klenba_core::NamespaceId::from_bytes([1; 16]),
            klenba_core::UserId::from_bytes([1; 16]),
        )
        .await
        .unwrap_err(); // no such user: foreign keys are on
        drop(tx);
        opened.store.close().await;

        assert_eq!(
            init(dir.path()).await.unwrap(),
            InitOutcome::AlreadyInitialized
        );
        assert_eq!(std::fs::read(dir.path().join(SECRET_FILE)).unwrap(), secret);
    }

    fn bucket(name: &str) -> ChunkStore {
        ChunkStore::S3(crate::config::S3Settings {
            endpoint: "https://e.example".parse().unwrap(),
            bucket: name.into(),
            region: "auto".into(),
            access_key_id: "k".into(),
            secret_access_key: "s".into(),
        })
    }

    async fn recorded(data: &DataDir) -> String {
        data.store
            .begin_read()
            .await
            .unwrap()
            .server_meta("chunk_store")
            .await
            .unwrap()
            .unwrap()
    }

    async fn store_a_chunk(data: &DataDir) {
        let (_, ns) = klenba_rules::conformance::user_with_namespace(&data.store, 1).await;
        let mut tx = data.store.write_namespace(ns).await.unwrap();
        tx.insert_chunk(
            klenba_core::ChunkId::from_bytes([1; 32]),
            10,
            0,
            &crate::blob::BlobName::random().unwrap(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn a_new_server_records_its_bucket() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).await.unwrap();
        let data = open(dir.path(), &bucket("b")).await.unwrap();
        assert_eq!(recorded(&data).await, "s3:https://e.example/b");
        assert!(matches!(data.blobs, Blobs::S3(_)));
    }

    #[tokio::test]
    async fn chunks_on_disk_refuse_a_bucket() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).await.unwrap();
        let data = open(dir.path(), &ChunkStore::Disk).await.unwrap();
        store_a_chunk(&data).await;
        data.store.close().await;

        let err = open(dir.path(), &bucket("b")).await.err().unwrap();
        assert!(matches!(err, DataDirError::WrongStore { .. }));
        assert!(
            err.to_string().contains("klenba-server admin move-chunks"),
            "{err}"
        );
        let data = open(dir.path(), &ChunkStore::Disk).await.unwrap();
        assert_eq!(recorded(&data).await, "disk", "nothing changed");
    }

    #[tokio::test]
    async fn chunks_in_a_bucket_refuse_disk_and_other_buckets() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).await.unwrap();
        let data = open(dir.path(), &bucket("b")).await.unwrap();
        store_a_chunk(&data).await;
        data.store.close().await;

        let err = open(dir.path(), &ChunkStore::Disk).await.err().unwrap();
        assert!(
            err.to_string()
                .contains("the chunks are in the bucket https://e.example/b"),
            "{err}"
        );
        let err = open(dir.path(), &bucket("other")).await.err().unwrap();
        assert!(
            err.to_string()
                .contains("the settings name https://e.example/other"),
            "{err}"
        );
        open(dir.path(), &bucket("b")).await.unwrap();
    }

    #[tokio::test]
    async fn one_server_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            lock(dir.path()),
            Err(DataDirError::NotInitialized(_))
        ));
        init(dir.path()).await.unwrap();
        let held = lock(dir.path()).unwrap();
        let err = lock(dir.path()).err().unwrap();
        assert!(err.to_string().contains("stop it first"), "{err}");
        drop(held);
        lock(dir.path()).unwrap();
    }

    #[tokio::test]
    async fn opening_an_uninitialized_directory_says_to_run_init() {
        let dir = tempfile::tempdir().unwrap();
        let err = open(dir.path(), &ChunkStore::Disk).await.err().unwrap();
        assert!(matches!(err, DataDirError::NotInitialized(_)));
        assert!(err.to_string().contains("run `klenba-server init` first"));
        assert!(
            !dir.path().join(DATABASE_FILE).exists(),
            "open must not create a database"
        );
    }
}
