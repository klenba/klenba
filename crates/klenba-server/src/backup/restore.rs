//! Putting a backup back into a data directory: checked in full before anything changes,
//! and nothing deleted, only moved aside.

use std::fs;
use std::io::Write;
use std::path::Path;

use super::{BackupError, BackupKey, format, name};
use crate::admin::format_time;
use crate::blob::S3BlobStore;
use crate::datadir::{CHUNKS_DIR, DATABASE_FILE, SECRET_FILE};
use crate::store::SqliteStore;

/// Where the backup's database is written and checked before it takes the place of the
/// current one.
const RESTORING: &str = "klenba.db.restoring";

/// What a restore did.
#[derive(Debug)]
pub struct Restored {
    pub name: String,
    /// When the backup was taken, in Unix seconds.
    pub taken_at: i64,
    /// The files that were in the way, and the names they were moved to.
    pub moved_aside: Vec<(String, String)>,
}

impl Restored {
    /// What the operator needs to know, including what the computers must do.
    pub fn report(&self) -> String {
        let taken = format_time(self.taken_at);
        let mut text = format!("Restored the backup {}, taken {taken}.\n", self.name);
        for (from, to) in &self.moved_aside {
            text.push_str(&format!("Moved {from} aside as {to}.\n"));
        }
        text.push_str(&format!(
            "Every computer that synced since {taken} must sign out and in again \
             (`klenba logout`, then `klenba login`): until then it can miss changes.\n"
        ));
        text
    }
}

/// Restores the backup `name` from `bucket` into `data_dir`, which the caller has locked.
/// `now` names the files moved aside.
pub async fn restore(
    bucket: &S3BlobStore,
    key: &BackupKey,
    data_dir: &Path,
    name: &str,
    now: i64,
) -> Result<Restored, BackupError> {
    let name = name.strip_suffix(name::EXTENSION).unwrap_or(name);
    if name::time_of(name).is_none() {
        return Err(BackupError::new(format!(
            "`{name}` is not a backup name; `klenba-server admin restore-backup` lists them"
        )));
    }
    let object = bucket
        .get_backup(&format!("{name}{}", name::EXTENSION))
        .await?
        .ok_or_else(|| BackupError::new(format!("there is no backup {name} in the bucket")))?;
    let contents = format::open(key, name, &object)
        .map_err(|e| BackupError::new(format!("the backup {name} was not restored: {e}")))?;

    // The database, written beside the current one and checked before anything moves.
    let restoring = data_dir.join(RESTORING);
    let _ = fs::remove_file(&restoring);
    write_synced(&restoring, &contents.database, 0o600)?;
    if let Err(e) = SqliteStore::check_file(&restoring).await {
        let _ = fs::remove_file(&restoring);
        return Err(BackupError::new(format!(
            "the backup {name} was not restored: its database failed its check: {e}"
        )));
    }

    // Everything in the way moves aside; a journal left beside the new database would
    // be replayed into it.
    let suffix = format!(".replaced-{}", name::for_time(now));
    let in_the_way: Vec<(String, String)> = [
        DATABASE_FILE.to_owned(),
        format!("{DATABASE_FILE}-wal"),
        format!("{DATABASE_FILE}-shm"),
        SECRET_FILE.to_owned(),
    ]
    .into_iter()
    .filter(|file| data_dir.join(file).exists())
    .map(|file| {
        let aside = format!("{file}{suffix}");
        (file, aside)
    })
    .collect();
    if let Some((_, taken)) = in_the_way.iter().find(|(_, to)| data_dir.join(to).exists()) {
        let _ = fs::remove_file(&restoring);
        return Err(BackupError::new(format!(
            "{taken} already exists; wait a second and run the restore again"
        )));
    }
    for (from, to) in &in_the_way {
        fs::rename(data_dir.join(from), data_dir.join(to))?;
    }

    fs::rename(&restoring, data_dir.join(DATABASE_FILE))?;
    write_synced(&data_dir.join(SECRET_FILE), &*contents.secret, 0o600)?;
    fs::create_dir_all(data_dir.join(CHUNKS_DIR))?;
    fs::File::open(data_dir)?.sync_all()?;
    Ok(Restored {
        name: name.to_owned(),
        taken_at: contents.taken_at,
        moved_aside: in_the_way,
    })
}

/// Writes a new file with `mode` and flushes it to disk.
fn write_synced(path: &Path, bytes: &[u8], mode: u32) -> Result<(), BackupError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    let mut file = options
        .open(path)
        .map_err(|e| BackupError::new(format!("cannot write {}: {e}", path.display())))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::backup::tests::{DAY, T, World, world};
    use crate::config::ChunkStore;
    use crate::datadir;

    /// Every file in `dir` with its bytes: what a restore that fails must leave alone.
    fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (name, fs::read(e.path()).unwrap())
            })
            .collect()
    }

    /// A world with one backup taken at `T`, its server stopped.
    async fn backed_up() -> (World, String) {
        let w = world().await;
        let name = w.backups.take(T).await.unwrap();
        w.backups.store.close().await;
        (w, name)
    }

    #[tokio::test]
    async fn refused_while_the_server_runs() {
        let (w, _) = backed_up().await;
        let serving = datadir::lock(w.dir.path()).unwrap();
        let err = datadir::lock_to_restore(w.dir.path()).err().unwrap();
        assert!(err.to_string().contains("stop it first"), "{err}");
        drop(serving);
        datadir::lock_to_restore(w.dir.path()).unwrap();
    }

    #[tokio::test]
    async fn a_backup_that_fails_a_check_changes_nothing() {
        let (w, name) = backed_up().await;
        let before = snapshot(w.dir.path());
        let restore_with = |key: BackupKey| {
            let (bucket, dir, name) = (
                w.backups.bucket.clone(),
                w.dir.path().to_owned(),
                name.clone(),
            );
            async move { restore(&bucket, &key, &dir, &name, T + DAY).await }
        };

        let err = restore_with(BackupKey::random()).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("cannot be read with this backup key"),
            "{err}"
        );

        let file = format!("{name}{}", name::EXTENSION);
        let mut altered = w.backups.bucket.get_backup(&file).await.unwrap().unwrap();
        altered[60] ^= 1;
        w.backups.bucket.put_backup(&file, altered).await.unwrap();
        assert!(restore_with(w.key.clone()).await.is_err(), "altered");

        // Sealed properly, but not a klenba database inside.
        let plain = w.dir.path().join("plain.db");
        SqliteStore::open(&plain, true).await.unwrap().close().await;
        let sealed = format::seal(
            &w.key,
            &name,
            &format::Contents {
                taken_at: T,
                secret: zeroize::Zeroizing::new([1; 32]),
                database: zeroize::Zeroizing::new(fs::read(&plain).unwrap()),
            },
        );
        fs::remove_file(&plain).unwrap();
        w.backups.bucket.put_backup(&file, sealed).await.unwrap();
        let err = restore_with(w.key.clone()).await.unwrap_err();
        assert!(err.to_string().contains("not a klenba database"), "{err}");

        assert!(
            restore(
                &w.backups.bucket,
                &w.key,
                w.dir.path(),
                "20200101T000000Z",
                T
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("no backup 20200101T000000Z")
        );
        assert!(
            restore(&w.backups.bucket, &w.key, w.dir.path(), "yesterday", T)
                .await
                .unwrap_err()
                .to_string()
                .contains("not a backup name")
        );
        let after = snapshot(w.dir.path());
        let differ: Vec<&String> = before
            .keys()
            .chain(after.keys())
            .filter(|k| before.get(*k) != after.get(*k))
            .collect();
        assert!(differ.is_empty(), "nothing changed, but {differ:?} did");
    }

    #[tokio::test]
    async fn the_files_in_the_way_are_moved_aside() {
        let (w, name) = backed_up().await;
        let dir = w.dir.path();
        let old_secret = fs::read(dir.join(datadir::SECRET_FILE)).unwrap();
        fs::write(dir.join("klenba.db-wal"), b"an old journal").unwrap();
        fs::write(dir.join("klenba.db-shm"), b"its index").unwrap();
        let before = snapshot(dir);

        let restored = restore(
            &w.backups.bucket,
            &w.key,
            dir,
            &format!("{name}.klenba-backup"),
            T + DAY,
        )
        .await
        .unwrap();
        assert_eq!(
            (restored.name.as_str(), restored.taken_at),
            (name.as_str(), T)
        );
        let after = snapshot(dir);
        let suffix = format!(".replaced-{}", name::for_time(T + DAY));
        for file in ["klenba.db", "klenba.db-wal", "klenba.db-shm", "server.key"] {
            assert_eq!(
                after.get(&format!("{file}{suffix}")),
                before.get(file),
                "{file} kept, under its new name"
            );
        }
        assert_eq!(restored.moved_aside.len(), 4);
        assert!(
            !after.contains_key("klenba.db-wal"),
            "no old journal beside the new one"
        );
        assert!(
            !after.keys().any(|k| k.starts_with(RESTORING)),
            "nothing of the check left: {:?}",
            after.keys()
        );
        assert_eq!(
            after["server.key"], old_secret,
            "the backup's secret: the same server"
        );
        SqliteStore::check_file(&dir.join(datadir::DATABASE_FILE))
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("server.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn into_an_empty_directory() {
        let (w, name) = backed_up().await;
        let empty = tempfile::tempdir().unwrap();
        let dir = empty.path().join("new-server");
        let _lock = datadir::lock_to_restore(&dir).unwrap();
        let restored = restore(&w.backups.bucket, &w.key, &dir, &name, T + DAY)
            .await
            .unwrap();
        assert!(restored.moved_aside.is_empty());
        let data = datadir::open(&dir, &ChunkStore::S3(w.bucket.settings()))
            .await
            .unwrap();
        assert_eq!(
            data.secret.to_vec(),
            fs::read(w.dir.path().join(datadir::SECRET_FILE)).unwrap()
        );
        assert!(dir.join(datadir::CHUNKS_DIR).is_dir());

        let report = restored.report();
        assert!(
            report.contains(&format!(
                "Restored the backup {name}, taken 2026-10-01 03:00 UTC"
            )),
            "{report}"
        );
        assert!(report.contains("must sign out and in again"), "{report}");
    }
}
