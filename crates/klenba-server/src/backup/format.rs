//! The home server's backups: version 1 of the backup format (`klenba_core::backup`),
//! holding the server secret and a copy of the database.
//!
//! ```text
//! contents = server secret (32) | database copy
//! ```

use zeroize::Zeroizing;

pub use klenba_core::backup::format::OpenError;
use klenba_core::backup::format::{self as sealed, SERVER};

use super::BackupKey;

/// What a backup holds.
pub struct Contents {
    /// When the copy was taken, in Unix seconds.
    pub taken_at: i64,
    /// The server secret, `server.key`.
    pub secret: Zeroizing<[u8; 32]>,
    /// The database copy.
    pub database: Zeroizing<Vec<u8>>,
}

/// Encrypts `contents` as the backup called `name`.
pub fn seal(key: &BackupKey, name: &str, contents: &Contents) -> Vec<u8> {
    let mut plain = Zeroizing::new(Vec::with_capacity(32 + contents.database.len()));
    plain.extend_from_slice(&*contents.secret);
    plain.extend_from_slice(&contents.database);
    sealed::seal(key, name, SERVER, contents.taken_at, &plain)
}

/// Decrypts and checks the backup called `name`. The Worker's backups are not this
/// server's to read.
pub fn open(key: &BackupKey, name: &str, object: &[u8]) -> Result<Contents, OpenError> {
    let opened = sealed::open(key, name, SERVER, object)?;
    if opened.contents.len() < 32 {
        return Err(OpenError::NotABackup);
    }
    let mut secret = Zeroizing::new([0u8; 32]);
    secret.copy_from_slice(&opened.contents[..32]);
    Ok(Contents {
        taken_at: opened.taken_at,
        secret,
        database: Zeroizing::new(opened.contents[32..].to_vec()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::name;

    /// Bytes that look like a database holding a username.
    fn contents(taken_at: i64) -> Contents {
        let mut database = b"SQLite format 3\0".to_vec();
        database.extend_from_slice(b"...users...yuritomanek...");
        Contents {
            taken_at,
            secret: Zeroizing::new([7; 32]),
            database: Zeroizing::new(database),
        }
    }

    const T: i64 = 1_790_823_600; // 2026-10-01 03:00:00 UTC

    #[test]
    fn a_round_trip() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let sealed = seal(&key, &name, &contents(T));
        let opened = open(&key, &name, &sealed).unwrap();
        assert_eq!(opened.taken_at, T);
        assert_eq!(*opened.secret, [7; 32]);
        assert_eq!(*opened.database, *contents(T).database);
    }

    #[test]
    fn nothing_readable_without_the_key() {
        let sealed = seal(&BackupKey::random(), &name::for_time(T), &contents(T));
        let has = |needle: &[u8]| sealed.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"SQLite format 3"));
        assert!(!has(b"yuritomanek"));
        assert!(!has(&[7; 32]), "nor the server secret");
    }

    #[test]
    fn a_workers_backup_is_not_this_servers() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let worker = sealed::seal(&key, &name, sealed::WORKER, T, b"{\"version\":1}");
        assert_eq!(
            open(&key, &name, &worker).err(),
            Some(OpenError::NotABackup)
        );
    }
}
