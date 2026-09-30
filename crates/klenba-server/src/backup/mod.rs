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

/// How many backups are kept: the newest.
pub const KEPT: usize = 7;

/// A backup is due when the newest is more than this old.
pub const DUE_AFTER_SECS: i64 = 24 * 60 * 60;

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
        Ok(match self.list().await?.first() {
            None => true,
            Some(newest) => now - newest.taken_at > DUE_AFTER_SECS,
        })
    }

    /// Takes a backup now: a consistent copy of the database with the secret, sealed
    /// with the key and stored in the bucket; then only the newest [`KEPT`] are kept.
    /// Returns its name. A failure stores nothing and removes nothing.
    pub async fn take(&self, now: i64) -> Result<String, BackupError> {
        let database = copy::copy_database(&self.store, &self.data_dir).await?;
        let name = name::for_time(now);
        let sealed = format::seal(
            &self.key,
            &name,
            &format::Contents {
                taken_at: now,
                secret: Zeroizing::new(*self.secret),
                database,
            },
        );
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

/// The key backups are encrypted with: 256 random bits, written as 64 hex digits.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupKey(Zeroizing<[u8; 32]>);

impl BackupKey {
    /// A new key from the operating system's random generator.
    pub fn random() -> BackupKey {
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *key).expect("operating system random number generator failed");
        BackupKey(key)
    }

    /// A key from its 64 hex digits, surrounding whitespace ignored.
    pub fn parse(text: &str) -> Option<BackupKey> {
        let text = text.trim().as_bytes();
        if text.len() != 64 {
            return None;
        }
        let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut key = Zeroizing::new([0u8; 32]);
        for (byte, pair) in key.iter_mut().zip(text.chunks(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(BackupKey(key))
    }

    /// The 64 hex digits, as `klenba-server admin backup-key` prints them.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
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

impl fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupKey(hidden)")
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
        for day in 0..8 {
            w.backups.take(T + day * DAY).await.unwrap();
        }
        let listed = w.backups.list().await.unwrap();
        assert_eq!(listed.len(), KEPT);
        assert_eq!(listed[0].taken_at, T + 7 * DAY, "newest first");
        assert_eq!(listed[KEPT - 1].taken_at, T + DAY, "the oldest went");
        assert!(w.bucket.keys().contains(&"backups/notes.txt".to_owned()));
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
        // The copy cannot be written: something is in its way.
        let blocker = w.dir.path().join(copy::TEMP_FILE);
        std::fs::create_dir(&blocker).unwrap();
        crate::every_hour(&state, 0).await;
        assert!(w.backups.list().await.unwrap().is_empty());
        std::fs::remove_dir(&blocker).unwrap();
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
        assert!(
            !w.dir.path().join(copy::TEMP_FILE).exists(),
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
