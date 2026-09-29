//! The data directory: `klenba.db`, `server.key` and `chunks/`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::blob::DiskBlobStore;
use crate::store::{SqliteStore, StoreError};

pub const DATABASE_FILE: &str = "klenba.db";
pub const SECRET_FILE: &str = "server.key";
pub const CHUNKS_DIR: &str = "chunks";

#[derive(Debug)]
pub enum DataDirError {
    /// `serve` or an admin command ran before `init`.
    NotInitialized(PathBuf),
    Io(io::Error),
    Store(StoreError),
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
            DataDirError::Store(e) => write!(f, "{e}"),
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
    pub blobs: DiskBlobStore,
    /// Keys the fake prelogin salts. Never leaves the server.
    pub secret: [u8; 32],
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

/// Opens an initialized data directory and applies any pending migrations.
pub async fn open(dir: &Path) -> Result<DataDir, DataDirError> {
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
    Ok(DataDir {
        store,
        blobs: DiskBlobStore::new(dir.join(CHUNKS_DIR)),
        secret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        open(&data).await.unwrap();
    }

    #[tokio::test]
    async fn running_init_again_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).await.unwrap();
        let secret = std::fs::read(dir.path().join(SECRET_FILE)).unwrap();
        let opened = open(dir.path()).await.unwrap();
        let mut tx = crate::store::Store::begin_write(&opened.store, None)
            .await
            .unwrap();
        crate::store::StoreTx::insert_namespace(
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

    #[tokio::test]
    async fn opening_an_uninitialized_directory_says_to_run_init() {
        let dir = tempfile::tempdir().unwrap();
        let err = open(dir.path()).await.err().unwrap();
        assert!(matches!(err, DataDirError::NotInitialized(_)));
        assert!(err.to_string().contains("run `klenba-server init` first"));
        assert!(
            !dir.path().join(DATABASE_FILE).exists(),
            "open must not create a database"
        );
    }
}
