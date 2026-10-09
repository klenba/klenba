//! One backup as stored: its contents, encrypted and authenticated with the backup key,
//! and bound to the backup's name.
//!
//! ```text
//! object = magic "KLBACKUP" (8) | version (1) | nonce (24) | ciphertext || tag (16)
//! AAD    = magic | version | name
//! plain  = taken_at (8, big-endian Unix seconds) | contents
//! ```
//!
//! What the contents are depends on the version, and each reader opens only its own:
//! - [`SERVER`] (1): the home server's secret (32 bytes) and a copy of its database;
//! - [`WORKER`] (2): the Worker's export, `klenba_protocol::export::Export`, as JSON.
//!
//! A backup renamed to pass as another fails authentication, since the name is in the
//! associated data; opening also checks that the time inside matches the name.

use std::fmt;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use super::{BackupKey, name};

/// The home server's backups: its secret and database.
pub const SERVER: u8 = 1;
/// The Worker's backups: an export.
pub const WORKER: u8 = 2;

const MAGIC: &[u8; 8] = b"KLBACKUP";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC.len() + 1 + NONCE_LEN;

/// An opened backup.
pub struct Opened {
    /// When it was taken, in Unix seconds.
    pub taken_at: i64,
    /// What it holds, as its version says.
    pub contents: Zeroizing<Vec<u8>>,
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

fn associated_data(version: u8, name: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.push(version);
    aad.extend_from_slice(name.as_bytes());
    aad
}

/// Encrypts `contents`, taken at `taken_at`, as the backup of `version` called `name`.
pub fn seal(key: &BackupKey, name: &str, version: u8, taken_at: i64, contents: &[u8]) -> Vec<u8> {
    seal_with_nonce(
        key,
        name,
        version,
        taken_at,
        crate::random::array(),
        contents,
    )
}

/// [`seal`] with a given nonce, for the test vectors.
pub(crate) fn seal_with_nonce(
    key: &BackupKey,
    name: &str,
    version: u8,
    taken_at: i64,
    nonce: [u8; NONCE_LEN],
    contents: &[u8],
) -> Vec<u8> {
    let mut plain = Zeroizing::new(Vec::with_capacity(8 + contents.len()));
    plain.extend_from_slice(&taken_at.to_be_bytes());
    plain.extend_from_slice(contents);
    let cipher = XChaCha20Poly1305::new(key.bytes().into());
    let sealed = cipher
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &plain,
                aad: &associated_data(version, name),
            },
        )
        .expect("encrypting in memory cannot fail");
    let mut object = Vec::with_capacity(HEADER_LEN + sealed.len());
    object.extend_from_slice(MAGIC);
    object.push(version);
    object.extend_from_slice(&nonce);
    object.extend_from_slice(&sealed);
    object
}

/// Decrypts and checks the backup of `version` called `name`. A backup of another
/// version is not one this reader reads.
pub fn open(key: &BackupKey, name: &str, version: u8, object: &[u8]) -> Result<Opened, OpenError> {
    if object.len() < HEADER_LEN + TAG_LEN + 8
        || &object[..MAGIC.len()] != MAGIC
        || object[MAGIC.len()] != version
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
                    aad: &associated_data(version, name),
                },
            )
            .map_err(|_| OpenError::WrongKeyOrAltered)?,
    );
    let taken_at = i64::from_be_bytes(plain[..8].try_into().expect("8 bytes"));
    if name::time_of(name) != Some(taken_at) {
        return Err(OpenError::WrongTime);
    }
    Ok(Opened {
        taken_at,
        contents: Zeroizing::new(plain[8..].to_vec()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes that look like a database holding a username.
    const CONTENTS: &[u8] = b"SQLite format 3\0...users...yuritomanek...";

    const T: i64 = 1_790_823_600; // 2026-10-01 03:00:00 UTC

    #[test]
    fn a_round_trip_in_each_version() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        for version in [SERVER, WORKER] {
            let sealed = seal(&key, &name, version, T, CONTENTS);
            let opened = open(&key, &name, version, &sealed).unwrap();
            assert_eq!((opened.taken_at, &opened.contents[..]), (T, CONTENTS));
            assert_ne!(
                sealed,
                seal(&key, &name, version, T, CONTENTS),
                "a new nonce each time"
            );
        }
    }

    #[test]
    fn nothing_readable_without_the_key() {
        let sealed = seal(
            &BackupKey::random(),
            &name::for_time(T),
            WORKER,
            T,
            CONTENTS,
        );
        let has = |needle: &[u8]| sealed.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"SQLite format 3"));
        assert!(!has(b"yuritomanek"));
    }

    #[test]
    fn each_version_refuses_the_other() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let server = seal(&key, &name, SERVER, T, CONTENTS);
        let worker = seal(&key, &name, WORKER, T, CONTENTS);
        assert_eq!(
            open(&key, &name, WORKER, &server).err(),
            Some(OpenError::NotABackup)
        );
        assert_eq!(
            open(&key, &name, SERVER, &worker).err(),
            Some(OpenError::NotABackup)
        );
        // Its version byte changed to pass as the other kind: the associated data differs.
        let mut relabelled = worker.clone();
        relabelled[MAGIC.len()] = SERVER;
        assert_eq!(
            open(&key, &name, SERVER, &relabelled).err(),
            Some(OpenError::WrongKeyOrAltered)
        );
    }

    #[test]
    fn anything_else_is_refused() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let sealed = seal(&key, &name, SERVER, T, CONTENTS);
        assert_eq!(
            open(&BackupKey::random(), &name, SERVER, &sealed).err(),
            Some(OpenError::WrongKeyOrAltered),
            "another key"
        );
        assert_eq!(
            open(&key, &name::for_time(T - 86_400), SERVER, &sealed).err(),
            Some(OpenError::WrongKeyOrAltered),
            "renamed as the day before"
        );
        let mut flipped = sealed.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert_eq!(
            open(&key, &name, SERVER, &flipped).err(),
            Some(OpenError::WrongKeyOrAltered)
        );
        assert_eq!(
            open(&key, &name, SERVER, &sealed[..sealed.len() - 5]).err(),
            Some(OpenError::WrongKeyOrAltered),
            "truncated"
        );
        assert_eq!(
            open(&key, &name, SERVER, &sealed[..20]).err(),
            Some(OpenError::NotABackup)
        );
        assert_eq!(
            open(
                &key,
                &name,
                SERVER,
                b"SQLite format 3\0 and more bytes than a header"
            )
            .err(),
            Some(OpenError::NotABackup)
        );
        // Sealed under the right name, but the time inside says otherwise.
        let mismatched = seal(&key, &name, SERVER, T + 60, CONTENTS);
        assert_eq!(
            open(&key, &name, SERVER, &mismatched).err(),
            Some(OpenError::WrongTime)
        );
    }
}
