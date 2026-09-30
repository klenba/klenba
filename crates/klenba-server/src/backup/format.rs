//! One backup as stored: the database copy and the server secret, encrypted and
//! authenticated with the backup key, and bound to the backup's name.
//!
//! ```text
//! object = magic "KLBACKUP" (8) | version 1 (1) | nonce (24) | ciphertext || tag (16)
//! AAD    = magic | version | name
//! plain  = taken_at (8, big-endian Unix seconds) | server secret (32) | database copy
//! ```
//!
//! A backup renamed to pass as another fails authentication, since the name is in the
//! associated data; opening also checks that the time inside matches the name.

use std::fmt;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use super::{BackupKey, name};

const MAGIC: &[u8; 8] = b"KLBACKUP";
const VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC.len() + 1 + NONCE_LEN;

/// What a backup holds.
pub struct Contents {
    /// When the copy was taken, in Unix seconds.
    pub taken_at: i64,
    /// The server secret, `server.key`.
    pub secret: Zeroizing<[u8; 32]>,
    /// The database copy.
    pub database: Zeroizing<Vec<u8>>,
}

/// Why a backup could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Not a backup in a format this server reads.
    NotABackup,
    /// The key is not the one it was sealed with, or the backup was altered or renamed.
    WrongKeyOrAltered,
    /// The time inside does not match the name.
    WrongTime,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            OpenError::NotABackup => "it is not a klenba backup this server can read",
            OpenError::WrongKeyOrAltered => {
                "it cannot be read with this backup key, or it was altered or renamed"
            }
            OpenError::WrongTime => "the time inside it does not match its name",
        })
    }
}

impl std::error::Error for OpenError {}

fn associated_data(name: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.push(VERSION);
    aad.extend_from_slice(name.as_bytes());
    aad
}

/// Encrypts `contents` as the backup called `name`.
pub fn seal(key: &BackupKey, name: &str, contents: &Contents) -> Vec<u8> {
    let mut plain = Zeroizing::new(Vec::with_capacity(8 + 32 + contents.database.len()));
    plain.extend_from_slice(&contents.taken_at.to_be_bytes());
    plain.extend_from_slice(&*contents.secret);
    plain.extend_from_slice(&contents.database);
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).expect("operating system random number generator failed");
    let cipher = XChaCha20Poly1305::new(key.bytes().into());
    let sealed = cipher
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &plain,
                aad: &associated_data(name),
            },
        )
        .expect("encrypting in memory cannot fail");
    let mut object = Vec::with_capacity(HEADER_LEN + sealed.len());
    object.extend_from_slice(MAGIC);
    object.push(VERSION);
    object.extend_from_slice(&nonce);
    object.extend_from_slice(&sealed);
    object
}

/// Decrypts and checks the backup called `name`.
pub fn open(key: &BackupKey, name: &str, object: &[u8]) -> Result<Contents, OpenError> {
    if object.len() < HEADER_LEN + TAG_LEN + 8 + 32
        || &object[..MAGIC.len()] != MAGIC
        || object[MAGIC.len()] != VERSION
    {
        return Err(OpenError::NotABackup);
    }
    let nonce: [u8; NONCE_LEN] = object[MAGIC.len() + 1..HEADER_LEN]
        .try_into()
        .expect("the header's length was checked");
    let cipher = XChaCha20Poly1305::new(key.bytes().into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &object[HEADER_LEN..],
                    aad: &associated_data(name),
                },
            )
            .map_err(|_| OpenError::WrongKeyOrAltered)?,
    );
    let taken_at = i64::from_be_bytes(plain[..8].try_into().expect("8 bytes"));
    if name::time_of(name) != Some(taken_at) {
        return Err(OpenError::WrongTime);
    }
    let mut secret = Zeroizing::new([0u8; 32]);
    secret.copy_from_slice(&plain[8..40]);
    Ok(Contents {
        taken_at,
        secret,
        database: Zeroizing::new(plain[40..].to_vec()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_ne!(
            sealed,
            seal(&key, &name, &contents(T)),
            "a new nonce each time"
        );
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
    fn anything_else_is_refused() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let sealed = seal(&key, &name, &contents(T));
        assert_eq!(
            open(&BackupKey::random(), &name, &sealed).err(),
            Some(OpenError::WrongKeyOrAltered),
            "another key"
        );
        assert_eq!(
            open(&key, &name::for_time(T - 86_400), &sealed).err(),
            Some(OpenError::WrongKeyOrAltered),
            "renamed as the day before"
        );
        let mut flipped = sealed.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert_eq!(
            open(&key, &name, &flipped).err(),
            Some(OpenError::WrongKeyOrAltered)
        );
        assert_eq!(
            open(&key, &name, &sealed[..sealed.len() - 5]).err(),
            Some(OpenError::WrongKeyOrAltered),
            "truncated"
        );
        assert_eq!(
            open(&key, &name, &sealed[..20]).err(),
            Some(OpenError::NotABackup)
        );
        assert_eq!(
            open(
                &key,
                &name,
                b"SQLite format 3\0 and more bytes than a header"
            )
            .err(),
            Some(OpenError::NotABackup)
        );
        // Sealed under the right name, but the time inside says otherwise.
        let mismatched = seal(&key, &name, &contents(T + 60));
        assert_eq!(
            open(&key, &name, &mismatched).err(),
            Some(OpenError::WrongTime)
        );
    }
}
