//! Backups of the server's database and secret to its chunk bucket, encrypted with a key
//! the owner keeps apart from both.

pub mod copy;
pub mod format;
pub mod name;
pub mod restore;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::blob::S3BlobStore;
use crate::store::SqliteStore;

pub use klenba_core::backup::{BackupKey, DUE_AFTER_SECS, KEPT};

/// A backup in the bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub name: String,
    /// When it was taken, in Unix seconds.
    pub taken_at: i64,
    /// Its size in the bucket, in bytes.
    pub size: u64,
}

/// A server's backups: what they are taken from, and where they go.
#[derive(Clone)]
pub struct Backups {
    store: SqliteStore,
    data_dir: PathBuf,
    secret: Arc<[u8; 32]>,
    bucket: S3BlobStore,
    key: BackupKey,
}

impl Backups {
    pub fn new(
        store: SqliteStore,
        data_dir: PathBuf,
        secret: Arc<[u8; 32]>,
        bucket: S3BlobStore,
        key: BackupKey,
    ) -> Backups {
        Backups {
            store,
            data_dir,
            secret,
            bucket,
            key,
        }
    }

    /// The backups in the bucket, newest first. Other files under `backups/` are left out.
    pub async fn list(&self) -> Result<Vec<Stored>, BackupError> {
        list(&self.bucket).await
    }

    /// Whether a backup is due at `now`: there is none, or the newest is more than a
    /// day old.
    pub async fn due(&self, now: i64) -> Result<bool, BackupError> {
        let newest = self.list().await?.first().map(|b| b.taken_at);
        Ok(klenba_core::backup::due(now, newest))
    }

    /// Takes a backup now: a consistent copy of the database with the secret, sealed
    /// with the key and stored in the bucket; then only the newest [`KEPT`] are kept.
    /// Returns its name. A failure stores nothing and removes nothing.
    pub async fn take(&self, now: i64) -> Result<String, BackupError> {
        let database = copy::copy_database(&self.store, &self.data_dir).await?;
        let name = name::for_time(now);
        // Sealing reads and encrypts the whole copy: off the threads that serve requests.
        let (key, secret, sealed_name) =
            (self.key.clone(), Zeroizing::new(*self.secret), name.clone());
        let sealed = tokio::task::spawn_blocking(move || {
            format::seal(
                &key,
                &sealed_name,
                &format::Contents {
                    taken_at: now,
                    secret,
                    database,
                },
            )
        })
        .await
        .map_err(|e| BackupError::new(format!("sealing the backup failed: {e}")))?;
        let size = sealed.len();
        self.bucket
            .put_backup(&format!("{name}{}", name::EXTENSION), sealed)
            .await?;
        tracing::info!("backed up the database as {name} ({size} bytes)");
        if let Err(e) = self.prune().await {
            tracing::warn!("could not remove old backups ({e}); the next backup will try again");
        }
        Ok(name)
    }

    /// Takes a backup if one is due at `now`. Returns its name if it took one.
    pub async fn take_if_due(&self, now: i64) -> Result<Option<String>, BackupError> {
        if self.due(now).await? {
            self.take(now).await.map(Some)
        } else {
            Ok(None)
        }
    }

    /// Removes all but the newest [`KEPT`] backups. Returns how many it removed.
    pub async fn prune(&self) -> Result<usize, BackupError> {
        let old: Vec<Stored> = self.list().await?.into_iter().skip(KEPT).collect();
        for backup in &old {
            self.bucket
                .delete_backup(&format!("{}{}", backup.name, name::EXTENSION))
                .await?;
        }
        Ok(old.len())
    }
}

/// The backups as `admin restore-backup` lists them: newest first, with when each was
/// taken and its size.
pub fn listing(stored: &[Stored]) -> String {
    if stored.is_empty() {
        return "No backups in the bucket yet.\n".to_owned();
    }
    stored
        .iter()
        .map(|b| {
            format!(
                "{}  taken {}  {}\n",
                b.name,
                crate::admin::format_time(b.taken_at),
                crate::admin::format_size(b.size)
            )
        })
        .collect()
}

/// The backups in `bucket`, newest first.
pub async fn list(bucket: &S3BlobStore) -> Result<Vec<Stored>, BackupError> {
    let mut stored: Vec<Stored> = bucket
        .list_backups()
        .await?
        .into_iter()
        .filter_map(|(file, size)| {
            let name = name::from_file(&file)?;
            Some(Stored {
                name: name.to_owned(),
                taken_at: name::time_of(name)?,
                size,
            })
        })
        .collect();
    stored.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(stored)
}

/// Why a backup or a restore failed, said for the operator.
#[derive(Debug)]
pub struct BackupError(String);

impl BackupError {
    pub fn new(message: impl Into<String>) -> BackupError {
        BackupError(message.into())
    }
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BackupError {}

impl From<crate::store::StoreError> for BackupError {
    fn from(e: crate::store::StoreError) -> Self {
        BackupError(e.to_string())
    }
}

impl From<std::io::Error> for BackupError {
    fn from(e: std::io::Error) -> Self {
        BackupError(e.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::blob::Blobs;
    use crate::config::ChunkStore;
    use crate::datadir;
    use crate::testing::TestBucket;

    pub(crate) const DAY: i64 = 24 * 60 * 60;
    /// 2026-10-01 03:00:00 UTC.
    pub(crate) const T: i64 = 1_790_823_600;

    pub(crate) struct World {
        pub dir: tempfile::TempDir,
        pub bucket: TestBucket,
        pub key: BackupKey,
        pub backups: Backups,
    }

    /// An initialized data directory whose chunks are in a test bucket, with a key.
    pub(crate) async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        datadir::init(dir.path()).await.unwrap();
        let bucket = TestBucket::start().await;
        let data = datadir::open(dir.path(), &ChunkStore::S3(bucket.settings()))
            .await
            .unwrap();
        let Blobs::S3(s3) = &data.blobs else {
            panic!("opened on the bucket")
        };
        let key = BackupKey::random();
        let backups = Backups::new(
            data.store.clone(),
            dir.path().to_owned(),
            Arc::new(data.secret),
            s3.clone(),
            key.clone(),
        );
        World {
            dir,
            bucket,
            key,
            backups,
        }
    }

    fn backup_keys(bucket: &TestBucket) -> Vec<String> {
        let mut keys: Vec<String> = bucket
            .keys()
            .into_iter()
            .filter(|k| k.starts_with("backups/"))
            .collect();
        keys.sort();
        keys
    }

    #[tokio::test]
    async fn a_backup_is_stored_under_its_name() {
        let w = world().await;
        let name = w.backups.take(T).await.unwrap();
        assert_eq!(name, "20261001T030000Z");
        assert_eq!(
            backup_keys(&w.bucket),
            vec!["backups/20261001T030000Z.klenba-backup"]
        );
        let listed = w.backups.list().await.unwrap();
        assert_eq!((listed.len(), listed[0].taken_at), (1, T));

        // It holds the secret and a sound copy of the database.
        let object = w
            .backups
            .bucket
            .get_backup("20261001T030000Z.klenba-backup")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(listed[0].size, object.len() as u64);
        let contents = format::open(&w.key, &name, &object).unwrap();
        let secret = std::fs::read(w.dir.path().join(datadir::SECRET_FILE)).unwrap();
        assert_eq!(contents.secret.to_vec(), secret);
        let copy = w.dir.path().join("copy.db");
        std::fs::write(&copy, &*contents.database).unwrap();
        SqliteStore::check_file(&copy).await.unwrap();
    }

    #[tokio::test]
    async fn seven_are_kept_and_nothing_else_is_touched() {
        let w = world().await;
        w.backups
            .bucket
            .put_backup("notes.txt", b"the owner's own".to_vec())
            .await
            .unwrap();
        // The Worker's backups share the bucket, and are not this server's.
        let worker = "20260901T030000Z.klenba-worker-backup";
        w.backups
            .bucket
            .put_backup(worker, b"the Worker's".to_vec())
            .await
            .unwrap();
        for day in 0..8 {
            w.backups.take(T + day * DAY).await.unwrap();
        }
        let listed = w.backups.list().await.unwrap();
        assert_eq!(listed.len(), KEPT);
        assert_eq!(listed[0].taken_at, T + 7 * DAY, "newest first");
        assert_eq!(listed[KEPT - 1].taken_at, T + DAY, "the oldest went");
        assert!(w.bucket.keys().contains(&"backups/notes.txt".to_owned()));
        assert!(w.bucket.keys().contains(&format!("backups/{worker}")));
        assert!(listed.iter().all(|b| b.name != "20260901T030000Z"));
    }

    /// A server's state over the world's data directory and bucket, at `start`.
    async fn serving(w: &World, start: i64) -> crate::http::AppState {
        let data = datadir::open(w.dir.path(), &ChunkStore::S3(w.bucket.settings()))
            .await
            .unwrap();
        let mut state = crate::http::AppState::for_tests(data.store, data.blobs);
        state.clock = crate::clock::Clock::manual(start);
        state.backups = Some(w.backups.clone());
        state
    }

    #[tokio::test]
    async fn the_first_backup_at_startup() {
        let w = world().await;
        let state = serving(&w, T).await;
        crate::every_hour(&state, 0).await;
        assert_eq!(w.backups.list().await.unwrap()[0].taken_at, T);
        state.clock.advance(3600);
        crate::every_hour(&state, 1).await;
        assert_eq!(
            w.backups.list().await.unwrap().len(),
            1,
            "not due again yet"
        );
    }

    #[tokio::test]
    async fn a_restart_never_delays_a_backup() {
        let w = world().await;
        w.backups.take(T - 23 * 3600).await.unwrap();
        let state = serving(&w, T).await;
        crate::every_hour(&state, 0).await;
        assert_eq!(
            w.backups.list().await.unwrap().len(),
            1,
            "23 hours: not yet"
        );
        state.clock.advance(3600);
        crate::every_hour(&state, 1).await;
        assert_eq!(
            w.backups.list().await.unwrap().len(),
            1,
            "exactly a day: not yet"
        );
        state.clock.advance(3600);
        crate::every_hour(&state, 2).await;
        let listed = w.backups.list().await.unwrap();
        assert_eq!((listed.len(), listed[0].taken_at), (2, T + 2 * 3600));
    }

    #[tokio::test]
    async fn no_key_no_backups() {
        let w = world().await;
        let mut state = serving(&w, T).await;
        state.backups = None;
        crate::every_hour(&state, 0).await;
        assert!(w.backups.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_backup_is_tried_again() {
        let w = world().await;
        let state = serving(&w, T).await;
        // The copy cannot be written: a file is where its directory goes.
        let blocker = w.dir.path().join(copy::TEMP_DIR);
        std::fs::write(&blocker, b"in the way").unwrap();
        crate::every_hour(&state, 0).await;
        assert!(w.backups.list().await.unwrap().is_empty());
        std::fs::remove_file(&blocker).unwrap();
        state.clock.advance(3600);
        crate::every_hour(&state, 1).await;
        assert_eq!(w.backups.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unreachable_bucket_removes_nothing() {
        let mut w = world().await;
        w.backups.take(T).await.unwrap();
        w.backups.take(T + DAY).await.unwrap();
        let before = backup_keys(&w.bucket);
        w.bucket.stop();
        let err = w.backups.take(T + 2 * DAY).await.unwrap_err();
        assert!(err.to_string().contains("bucket"), "{err}");
        assert_eq!(backup_keys(&w.bucket), before);
        assert_eq!(
            std::fs::read_dir(w.dir.path().join(copy::TEMP_DIR))
                .unwrap()
                .count(),
            0,
            "no copy left behind"
        );
    }

    #[test]
    fn keys_in_hex() {
        let key = BackupKey::random();
        let hex = key.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(BackupKey::parse(&format!("  {hex}\n")), Some(key.clone()));
        assert_eq!(BackupKey::parse(&hex.to_uppercase()), Some(key.clone()));
        assert_ne!(BackupKey::random(), key, "a new key each time");
        assert!(!format!("{key:?}").contains(&hex[..8]), "never printed");
        for bad in [
            "",
            &hex[..63],
            &format!("{hex}0"),
            &format!("{}g", &hex[..63]),
        ] {
            assert_eq!(BackupKey::parse(bad), None, "{bad}");
        }
    }
}
