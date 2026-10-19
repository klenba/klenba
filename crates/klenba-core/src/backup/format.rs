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
//!
//! [`STREAM`] (3), the Worker's backups since they outgrew one piece, is sealed in
//! segments instead, so that neither side ever holds the whole backup ([`Sealer`],
//! [`Opener`]):
//!
//! ```text
//! object  = magic "KLBACKUP" (8) | version (1) | nonce prefix (16) | segment ...
//! segment = length (4, big-endian, of sealed) | last (1: 0 or 1) | sealed
//! sealed  = ciphertext || tag (16), nonce = prefix | index (8, big-endian)
//! AAD     = magic | version | index (8, big-endian) | last (1) | name
//! plain   = taken_at (8) | contents, in segment 0; contents, in every later one
//! ```
//!
//! Each segment is bound to its place and to whether it ends the backup, so one
//! removed, repeated or moved fails authentication, and a backup cut short has no last
//! segment.

use std::fmt;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use super::{BackupKey, name};

/// The home server's backups: its secret and database.
pub const SERVER: u8 = 1;
/// The Worker's backups: an export.
pub const WORKER: u8 = 2;
/// The Worker's backups, in segments.
pub const STREAM: u8 = 3;

/// The bytes before a streamed backup's first segment.
pub const STREAM_HEADER_LEN: usize = MAGIC.len() + 1 + PREFIX_LEN;
/// The most sealed bytes one segment holds: a longer length is refused before anything
/// is allocated for it.
pub const MAX_SEGMENT: usize = 16 * 1024 * 1024;
/// The most contents one segment takes, in segment 0, which also holds `taken_at`.
pub const MAX_SEGMENT_CONTENTS: usize = MAX_SEGMENT - TAG_LEN - 8;

const MAGIC: &[u8; 8] = b"KLBACKUP";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC.len() + 1 + NONCE_LEN;
const PREFIX_LEN: usize = 16;
/// A segment's length and last flag.
const FRAME_LEN: usize = 5;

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

/// The version an object's first bytes say it is, if they are a backup's.
pub fn version_of(head: &[u8]) -> Option<u8> {
    (head.len() > MAGIC.len() && &head[..MAGIC.len()] == MAGIC).then(|| head[MAGIC.len()])
}

/// Contents too long for one segment: more than [`MAX_SEGMENT_CONTENTS`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooLong;

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "more than {MAX_SEGMENT_CONTENTS} bytes for one backup segment"
        )
    }
}

impl std::error::Error for TooLong {}

fn segment_nonce(prefix: &[u8; PREFIX_LEN], index: u64) -> XNonce {
    let mut nonce = [0u8; NONCE_LEN];
    nonce[..PREFIX_LEN].copy_from_slice(prefix);
    nonce[PREFIX_LEN..].copy_from_slice(&index.to_be_bytes());
    XNonce::from(nonce)
}

fn segment_aad(version: u8, index: u64, last: bool, name: &str) -> Vec<u8> {
    let mut aad = MAGIC.to_vec();
    aad.push(version);
    aad.extend_from_slice(&index.to_be_bytes());
    aad.push(u8::from(last));
    aad.extend_from_slice(name.as_bytes());
    aad
}

/// Seals a streamed backup one segment at a time: the header first, then each
/// segment's bytes, to be stored one after another.
pub struct Sealer {
    cipher: XChaCha20Poly1305,
    prefix: [u8; PREFIX_LEN],
    name: String,
    version: u8,
    taken_at: i64,
    index: u64,
}

impl Sealer {
    /// A sealer for the backup of `version` called `name`, taken at `taken_at`, and the
    /// header its object starts with.
    pub fn new(key: &BackupKey, name: &str, version: u8, taken_at: i64) -> (Sealer, Vec<u8>) {
        Sealer::with_prefix(key, name, version, taken_at, crate::random::array())
    }

    /// [`Sealer::new`] with a given nonce prefix, for the test vectors.
    pub(crate) fn with_prefix(
        key: &BackupKey,
        name: &str,
        version: u8,
        taken_at: i64,
        prefix: [u8; PREFIX_LEN],
    ) -> (Sealer, Vec<u8>) {
        let mut header = Vec::with_capacity(STREAM_HEADER_LEN);
        header.extend_from_slice(MAGIC);
        header.push(version);
        header.extend_from_slice(&prefix);
        let sealer = Sealer {
            cipher: XChaCha20Poly1305::new(key.bytes().into()),
            prefix,
            name: name.to_owned(),
            version,
            taken_at,
            index: 0,
        };
        (sealer, header)
    }

    /// The next segment, holding `contents`, with more to come.
    pub fn segment(&mut self, contents: &[u8]) -> Result<Vec<u8>, TooLong> {
        self.seal(contents, false)
    }

    /// The last segment, holding `contents`. Nothing may follow it.
    pub fn finish(mut self, contents: &[u8]) -> Result<Vec<u8>, TooLong> {
        self.seal(contents, true)
    }

    fn seal(&mut self, contents: &[u8], last: bool) -> Result<Vec<u8>, TooLong> {
        if contents.len() > MAX_SEGMENT_CONTENTS {
            return Err(TooLong);
        }
        let mut plain = Zeroizing::new(Vec::with_capacity(8 + contents.len()));
        if self.index == 0 {
            plain.extend_from_slice(&self.taken_at.to_be_bytes());
        }
        plain.extend_from_slice(contents);
        let sealed = self
            .cipher
            .encrypt(
                &segment_nonce(&self.prefix, self.index),
                Payload {
                    msg: &plain,
                    aad: &segment_aad(self.version, self.index, last, &self.name),
                },
            )
            .expect("encrypting in memory cannot fail");
        self.index += 1;
        let mut segment = Vec::with_capacity(FRAME_LEN + sealed.len());
        segment.extend_from_slice(
            &u32::try_from(sealed.len())
                .expect("bounded by MAX_SEGMENT")
                .to_be_bytes(),
        );
        segment.push(u8::from(last));
        segment.extend_from_slice(&sealed);
        Ok(segment)
    }
}

/// One opened segment of a streamed backup.
pub struct Segment {
    pub contents: Zeroizing<Vec<u8>>,
    /// Whether it ends the backup.
    pub last: bool,
}

/// Opens a streamed backup one segment at a time, from bytes read in any pieces.
pub struct Opener {
    cipher: XChaCha20Poly1305,
    prefix: [u8; PREFIX_LEN],
    name: String,
    version: u8,
    index: u64,
    taken_at: Option<i64>,
    finished: bool,
}

impl Opener {
    /// An opener for the backup of `version` called `name`, from its first
    /// [`STREAM_HEADER_LEN`] bytes (or more). A backup of another version is not one this
    /// reader reads.
    pub fn new(key: &BackupKey, name: &str, version: u8, head: &[u8]) -> Result<Opener, OpenError> {
        if head.len() < STREAM_HEADER_LEN || version_of(head) != Some(version) {
            return Err(OpenError::NotABackup);
        }
        let prefix = head[MAGIC.len() + 1..STREAM_HEADER_LEN]
            .try_into()
            .expect("the header's length was checked");
        Ok(Opener {
            cipher: XChaCha20Poly1305::new(key.bytes().into()),
            prefix,
            name: name.to_owned(),
            version,
            index: 0,
            taken_at: None,
            finished: false,
        })
    }

    /// The next segment, from `bytes`, the object's bytes from just after the last segment
    /// opened (or the header): how many of them it took, and what it holds. `None` until
    /// `bytes` holds a whole segment.
    pub fn next(&mut self, bytes: &[u8]) -> Result<Option<(usize, Segment)>, OpenError> {
        if self.finished {
            // Nothing follows the last segment.
            return match bytes.is_empty() {
                true => Ok(None),
                false => Err(OpenError::WrongKeyOrAltered),
            };
        }
        let Some(frame) = bytes.get(..FRAME_LEN) else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(frame[..4].try_into().expect("4 bytes")) as usize;
        let last = match frame[4] {
            0 => false,
            1 => true,
            _ => return Err(OpenError::WrongKeyOrAltered),
        };
        let least = TAG_LEN + if self.index == 0 { 8 } else { 0 };
        if !(least..=MAX_SEGMENT).contains(&len) {
            return Err(OpenError::WrongKeyOrAltered);
        }
        let Some(sealed) = bytes.get(FRAME_LEN..FRAME_LEN + len) else {
            return Ok(None);
        };
        let mut plain = Zeroizing::new(
            self.cipher
                .decrypt(
                    &segment_nonce(&self.prefix, self.index),
                    Payload {
                        msg: sealed,
                        aad: &segment_aad(self.version, self.index, last, &self.name),
                    },
                )
                .map_err(|_| OpenError::WrongKeyOrAltered)?,
        );
        if self.index == 0 {
            let taken_at = i64::from_be_bytes(plain[..8].try_into().expect("8 bytes"));
            if name::time_of(&self.name) != Some(taken_at) {
                return Err(OpenError::WrongTime);
            }
            self.taken_at = Some(taken_at);
            plain.drain(..8);
        }
        self.index += 1;
        self.finished = last;
        Ok(Some((
            FRAME_LEN + len,
            Segment {
                contents: plain,
                last,
            },
        )))
    }

    /// When the backup was taken, once its first segment is open.
    pub fn taken_at(&self) -> Option<i64> {
        self.taken_at
    }

    /// At the end of the object: refused unless its last segment was opened, as a backup
    /// cut short is.
    pub fn end(&self) -> Result<(), OpenError> {
        match self.finished {
            true => Ok(()),
            false => Err(OpenError::WrongKeyOrAltered),
        }
    }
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

    /// A segment's contents, and whether it was last.
    type Piece = (Vec<u8>, bool);

    const PIECES: [&[u8]; 4] = [b"the manifest", b"", b"a page of revisions", b"the end"];

    /// A streamed backup of [`PIECES`], as its header and segments.
    fn stream(key: &BackupKey, name: &str, taken_at: i64) -> (Vec<u8>, Vec<Vec<u8>>) {
        let (mut sealer, header) = Sealer::new(key, name, STREAM, taken_at);
        let (last, rest) = PIECES.split_last().unwrap();
        let mut segments: Vec<Vec<u8>> = rest.iter().map(|p| sealer.segment(p).unwrap()).collect();
        segments.push(sealer.finish(last).unwrap());
        (header, segments)
    }

    /// Opens `object`, fed `step` bytes at a time: each segment's contents and whether it
    /// was last, and when it was taken.
    fn open_stream(
        key: &BackupKey,
        name: &str,
        object: &[u8],
        step: usize,
    ) -> Result<(Vec<Piece>, Option<i64>), OpenError> {
        let mut opener = Opener::new(key, name, STREAM, object)?;
        let mut rest = &object[STREAM_HEADER_LEN..];
        let mut buffer = Vec::new();
        let mut opened = Vec::new();
        loop {
            while let Some((used, segment)) = opener.next(&buffer)? {
                buffer.drain(..used);
                opened.push((segment.contents.to_vec(), segment.last));
            }
            if rest.is_empty() {
                // Whatever is still buffered is a partial segment, or follows the last.
                if !buffer.is_empty() {
                    return Err(OpenError::WrongKeyOrAltered);
                }
                opener.end()?;
                return Ok((opened, opener.taken_at()));
            }
            let n = step.min(rest.len());
            buffer.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
        }
    }

    fn joined(header: &[u8], segments: &[Vec<u8>]) -> Vec<u8> {
        let mut object = header.to_vec();
        segments.iter().for_each(|s| object.extend_from_slice(s));
        object
    }

    #[test]
    fn a_stream_round_trip_in_any_pieces() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let (header, segments) = stream(&key, &name, T);
        let object = joined(&header, &segments);
        let expected: Vec<Piece> = PIECES
            .iter()
            .enumerate()
            .map(|(i, p)| (p.to_vec(), i == PIECES.len() - 1))
            .collect();
        for step in [1, 3, 7, 64, object.len()] {
            let (opened, taken_at) = open_stream(&key, &name, &object, step).unwrap();
            assert_eq!(opened, expected, "fed {step} bytes at a time");
            assert_eq!(taken_at, Some(T));
        }
        let (other, _) = stream(&key, &name, T);
        assert_ne!(header, other, "a new nonce prefix each time");
        let has = |needle: &[u8]| object.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"manifest") && !has(b"revisions"));
    }

    #[test]
    fn a_stream_altered_in_any_way_is_refused() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let (header, segments) = stream(&key, &name, T);
        let altered = |s: &[Vec<u8>]| open_stream(&key, &name, &joined(&header, s), 5).err();
        let refused = Some(OpenError::WrongKeyOrAltered);

        let mut removed = segments.clone();
        removed.remove(2);
        assert_eq!(altered(&removed), refused, "a segment removed");
        let mut repeated = segments.clone();
        repeated.insert(2, segments[2].clone());
        assert_eq!(altered(&repeated), refused, "a segment repeated");
        let mut swapped = segments.clone();
        swapped.swap(1, 2);
        assert_eq!(altered(&swapped), refused, "two segments swapped");
        assert_eq!(altered(&segments[..3]), refused, "the last cut off");
        let mut cut = segments.clone();
        let last = cut.last_mut().unwrap();
        last.truncate(last.len() - 1);
        assert_eq!(altered(&cut), refused, "the last cut short");
        let mut after = segments.clone();
        after.push(b"more".to_vec());
        assert_eq!(altered(&after), refused, "bytes after the last");
        let mut flagged = segments.clone();
        flagged[1][4] = 1;
        assert_eq!(altered(&flagged), refused, "a segment marked last");
        let mut unflagged = segments.clone();
        unflagged[3][4] = 0;
        assert_eq!(altered(&unflagged), refused, "the last marked not last");
        let mut badflag = segments.clone();
        badflag[2][4] = 2;
        assert_eq!(altered(&badflag), refused, "a flag that is neither");
        let mut flipped = segments.clone();
        let byte = flipped[2].len() - 3;
        flipped[2][byte] ^= 1;
        assert_eq!(altered(&flipped), refused, "a byte flipped");
        let mut huge = segments.clone();
        huge[1][..4].copy_from_slice(&(MAX_SEGMENT as u32 + 1).to_be_bytes());
        assert_eq!(altered(&huge), refused, "a length over the limit");

        let object = joined(&header, &segments);
        assert_eq!(
            open_stream(&BackupKey::random(), &name, &object, 5).err(),
            refused,
            "another key"
        );
        assert_eq!(
            open_stream(&key, &name::for_time(T - 86_400), &object, 5).err(),
            refused,
            "renamed as the day before"
        );
        let (header, segments) = stream(&key, &name, T + 60);
        assert_eq!(
            open_stream(&key, &name, &joined(&header, &segments), 5).err(),
            Some(OpenError::WrongTime),
            "sealed under the right name, but the time inside says otherwise"
        );
    }

    #[test]
    fn the_stream_and_the_whole_versions_refuse_each_other() {
        let key = BackupKey::random();
        let name = name::for_time(T);
        let (header, segments) = stream(&key, &name, T);
        let object = joined(&header, &segments);
        assert_eq!(version_of(&object), Some(STREAM));
        for version in [SERVER, WORKER] {
            assert_eq!(
                open(&key, &name, version, &object).err(),
                Some(OpenError::NotABackup)
            );
            let whole = seal(&key, &name, version, T, CONTENTS);
            assert_eq!(version_of(&whole), Some(version));
            assert_eq!(
                Opener::new(&key, &name, STREAM, &whole).err(),
                Some(OpenError::NotABackup)
            );
        }
        assert_eq!(
            Opener::new(&key, &name, STREAM, &header[..10]).err(),
            Some(OpenError::NotABackup),
            "too short for a header"
        );
        assert_eq!(version_of(b"SQLite format 3\0"), None);
    }

    #[test]
    fn contents_too_long_for_a_segment_are_refused() {
        let (mut sealer, _) = Sealer::new(&BackupKey::random(), &name::for_time(T), STREAM, T);
        let long = vec![0u8; MAX_SEGMENT_CONTENTS + 1];
        assert_eq!(sealer.segment(&long), Err(TooLong));
        assert!(sealer.segment(&long[1..]).is_ok(), "the most there can be");
    }
}
