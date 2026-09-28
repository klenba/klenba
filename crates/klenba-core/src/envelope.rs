//! The one ciphertext format used for chunks, entry metadata and wrapped keys.
//!
//! ```text
//! +---------+-----+----------+----------+----------------------+
//! | version | alg | key_id   | nonce    | ciphertext || tag    |
//! | 1       | 1   | 16       | 24       | n + 16               |
//! +---------+-----+----------+----------+----------------------+
//! ```
//!
//! Every ciphertext is bound to a [`Context`]: what it is and which object it belongs to.
//! Decrypting it as anything else fails.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

use crate::secret::Secret32;
use crate::{ChunkId, EntryId, Error, KeyId, NamespaceId, UserId, labels, random};

/// Format version 1.
pub const VERSION_1: u8 = 0x01;
/// XChaCha20-Poly1305 with a random 24-byte nonce.
pub const ALG_XCHACHA20_POLY1305: u8 = 0x01;

pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;
/// Version, algorithm and key ID: the part of the header bound into the associated data.
const BOUND_HEADER_LEN: usize = 2 + KeyId::LEN;
/// Everything before the ciphertext.
pub const HEADER_LEN: usize = BOUND_HEADER_LEN + NONCE_LEN;
/// Bytes added to every plaintext.
pub const OVERHEAD: usize = HEADER_LEN + TAG_LEN;

/// The kinds of key that are stored wrapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WrappedKeyKind {
    /// The master key, wrapped under the password key-encryption key.
    MasterByPassword = 1,
    /// The master key, wrapped under the recovery key-encryption key.
    MasterByRecovery = 2,
    /// A namespace key, wrapped under the master key.
    Namespace = 3,
    /// The X25519 private key, wrapped under the master key.
    X25519Private = 4,
}

/// What a ciphertext is, and which object it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Chunk {
        chunk_id: ChunkId,
    },
    Metadata {
        namespace_id: NamespaceId,
        entry_id: EntryId,
        rev: u64,
    },
    WrappedKey {
        kind: WrappedKeyKind,
        owner: UserId,
        key_id: KeyId,
    },
}

impl Context {
    fn label(&self) -> &'static str {
        match self {
            Context::Chunk { .. } => labels::ENVELOPE_CHUNK,
            Context::Metadata { .. } => labels::ENVELOPE_METADATA,
            Context::WrappedKey { .. } => labels::ENVELOPE_WRAP,
        }
    }

    /// Associated data: bound header, then the label (length-prefixed), then the identity.
    pub(crate) fn associated_data(&self, bound_header: &[u8]) -> Vec<u8> {
        let label = self.label().as_bytes();
        let mut ad = Vec::with_capacity(bound_header.len() + 1 + label.len() + 41);
        ad.extend_from_slice(bound_header);
        ad.push(label.len() as u8);
        ad.extend_from_slice(label);
        match self {
            Context::Chunk { chunk_id } => ad.extend_from_slice(chunk_id.as_bytes()),
            Context::Metadata {
                namespace_id,
                entry_id,
                rev,
            } => {
                ad.extend_from_slice(namespace_id.as_bytes());
                ad.extend_from_slice(entry_id.as_bytes());
                ad.extend_from_slice(&rev.to_be_bytes());
            }
            Context::WrappedKey {
                kind,
                owner,
                key_id,
            } => {
                ad.push(*kind as u8);
                ad.extend_from_slice(owner.as_bytes());
                ad.extend_from_slice(key_id.as_bytes());
            }
        }
        ad
    }
}

/// The unencrypted header of an envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    pub algorithm: u8,
    /// The key the envelope was encrypted under.
    pub key_id: KeyId,
}

/// Reads an envelope's header without decrypting it.
pub fn parse_header(envelope: &[u8]) -> Result<Header, Error> {
    let (&version, rest) = envelope
        .split_first()
        .ok_or_else(|| Error::malformed("empty envelope"))?;
    if version != VERSION_1 {
        return Err(Error::UnsupportedVersion(version));
    }
    let algorithm = *rest
        .first()
        .ok_or_else(|| Error::malformed("envelope shorter than its header"))?;
    if algorithm != ALG_XCHACHA20_POLY1305 {
        return Err(Error::UnsupportedAlgorithm(algorithm));
    }
    if envelope.len() < OVERHEAD {
        return Err(Error::malformed(format!(
            "envelope of {} bytes is shorter than the {OVERHEAD}-byte minimum",
            envelope.len()
        )));
    }
    let key_id = KeyId::from_bytes(envelope[2..BOUND_HEADER_LEN].try_into().unwrap());
    Ok(Header {
        version,
        algorithm,
        key_id,
    })
}

pub(crate) fn seal(key: &Secret32, key_id: KeyId, context: &Context, plaintext: &[u8]) -> Vec<u8> {
    seal_with_nonce(key, key_id, context, random::array(), plaintext)
}

/// Sealing with a caller-chosen nonce exists only so test vectors can be reproduced.
/// Real encryption always goes through [`seal`], which draws a fresh random nonce.
pub(crate) fn seal_with_nonce(
    key: &Secret32,
    key_id: KeyId,
    context: &Context,
    nonce: [u8; NONCE_LEN],
    plaintext: &[u8],
) -> Vec<u8> {
    let mut envelope = Vec::with_capacity(plaintext.len() + OVERHEAD);
    envelope.push(VERSION_1);
    envelope.push(ALG_XCHACHA20_POLY1305);
    envelope.extend_from_slice(key_id.as_bytes());
    let ad = context.associated_data(&envelope);
    envelope.extend_from_slice(&nonce);
    let ciphertext = cipher(key)
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: &ad,
            },
        )
        .expect("XChaCha20-Poly1305 accepts any plaintext length used by klenba");
    envelope.extend_from_slice(&ciphertext);
    envelope
}

pub(crate) fn open(
    key: &Secret32,
    key_id: KeyId,
    context: &Context,
    envelope: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let header = parse_header(envelope)?;
    if header.key_id != key_id {
        return Err(Error::KeyMismatch {
            expected: key_id,
            found: header.key_id,
        });
    }
    let ad = context.associated_data(&envelope[..BOUND_HEADER_LEN]);
    let nonce: [u8; NONCE_LEN] = envelope[BOUND_HEADER_LEN..HEADER_LEN].try_into().unwrap();
    cipher(key)
        .decrypt(
            &XNonce::from(nonce),
            Payload {
                msg: &envelope[HEADER_LEN..],
                aad: &ad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| Error::Integrity)
}

fn cipher(key: &Secret32) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new_from_slice(key.expose()).expect("key is 32 bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> (Secret32, KeyId) {
        (Secret32::random(), KeyId::random())
    }

    fn chunk_context(byte: u8) -> Context {
        Context::Chunk {
            chunk_id: ChunkId::from_bytes([byte; 32]),
        }
    }

    #[test]
    fn size_is_plaintext_plus_58() {
        let (k, id) = key();
        assert_eq!(OVERHEAD, 58);
        for n in [0, 1, 100, 4096] {
            let envelope = seal(&k, id, &chunk_context(1), &vec![7; n]);
            assert_eq!(envelope.len(), n + 58);
        }
    }

    #[test]
    fn round_trip() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        let envelope = seal(&k, id, &ctx, b"hello");
        assert_eq!(open(&k, id, &ctx, &envelope).unwrap().as_slice(), b"hello");
    }

    #[test]
    fn key_id_is_readable_without_decrypting() {
        let (k, id) = key();
        let envelope = seal(&k, id, &chunk_context(1), b"x");
        let header = parse_header(&envelope).unwrap();
        assert_eq!(header.key_id, id);
        assert_eq!(
            (header.version, header.algorithm),
            (VERSION_1, ALG_XCHACHA20_POLY1305)
        );
    }

    #[test]
    fn same_plaintext_encrypts_differently() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        assert_ne!(seal(&k, id, &ctx, b"same"), seal(&k, id, &ctx, b"same"));
    }

    #[test]
    fn swapped_chunk_is_detected() {
        let (k, id) = key();
        let envelope = seal(&k, id, &chunk_context(0xa), b"chunk a");
        assert_eq!(
            open(&k, id, &chunk_context(0xb), &envelope),
            Err(Error::Integrity)
        );
    }

    #[test]
    fn swapped_metadata_is_detected() {
        let (k, id) = key();
        let ns = NamespaceId::random();
        let entry = EntryId::random();
        let ctx = |entry_id, rev| Context::Metadata {
            namespace_id: ns,
            entry_id,
            rev,
        };
        let envelope = seal(&k, id, &ctx(entry, 6), b"meta");
        assert!(open(&k, id, &ctx(entry, 6), &envelope).is_ok());
        assert_eq!(
            open(&k, id, &ctx(entry, 7), &envelope),
            Err(Error::Integrity)
        );
        assert_eq!(
            open(&k, id, &ctx(EntryId::random(), 6), &envelope),
            Err(Error::Integrity)
        );
        let other_ns = Context::Metadata {
            namespace_id: NamespaceId::random(),
            entry_id: entry,
            rev: 6,
        };
        assert_eq!(open(&k, id, &other_ns, &envelope), Err(Error::Integrity));
    }

    #[test]
    fn purposes_cannot_be_confused() {
        let (k, id) = key();
        // Identities chosen so that the raw identity bytes line up as closely as possible.
        let chunk = Context::Chunk {
            chunk_id: ChunkId::from_bytes([0; 32]),
        };
        let metadata = Context::Metadata {
            namespace_id: NamespaceId::from_bytes([0; 16]),
            entry_id: EntryId::from_bytes([0; 16]),
            rev: 0,
        };
        let wrap = Context::WrappedKey {
            kind: WrappedKeyKind::Namespace,
            owner: UserId::from_bytes([0; 16]),
            key_id: KeyId::from_bytes([0; 16]),
        };
        let envelope = seal(&k, id, &chunk, b"data");
        assert_eq!(open(&k, id, &metadata, &envelope), Err(Error::Integrity));
        assert_eq!(open(&k, id, &wrap, &envelope), Err(Error::Integrity));
    }

    #[test]
    fn wrong_key_fails_without_plaintext() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        let envelope = seal(&k, id, &ctx, b"secret");
        assert_eq!(
            open(&Secret32::random(), id, &ctx, &envelope),
            Err(Error::Integrity)
        );
    }

    #[test]
    fn key_id_mismatch_is_reported_before_decrypting() {
        let (k, id) = key();
        let other = KeyId::random();
        let ctx = chunk_context(1);
        let envelope = seal(&k, id, &ctx, b"secret");
        // The right key under the wrong ID: refused on the ID alone.
        assert_eq!(
            open(&k, other, &ctx, &envelope),
            Err(Error::KeyMismatch {
                expected: other,
                found: id
            })
        );
    }

    #[test]
    fn every_altered_byte_is_rejected() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        let envelope = seal(&k, id, &ctx, b"a small plaintext");
        for position in 0..envelope.len() {
            let mut altered = envelope.clone();
            altered[position] ^= 0x01;
            let result = open(&k, id, &ctx, &altered);
            match position {
                0 => assert_eq!(result, Err(Error::UnsupportedVersion(VERSION_1 ^ 1))),
                1 => assert_eq!(
                    result,
                    Err(Error::UnsupportedAlgorithm(ALG_XCHACHA20_POLY1305 ^ 1))
                ),
                2..BOUND_HEADER_LEN => {
                    assert!(
                        matches!(result, Err(Error::KeyMismatch { .. })),
                        "byte {position}"
                    )
                }
                _ => assert_eq!(result, Err(Error::Integrity), "byte {position}"),
            }
        }
    }

    #[test]
    fn unknown_versions_and_algorithms_are_distinct_errors() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        let mut envelope = seal(&k, id, &ctx, b"x");
        envelope[0] = 0x02;
        assert_eq!(
            open(&k, id, &ctx, &envelope),
            Err(Error::UnsupportedVersion(2))
        );
        envelope[0] = VERSION_1;
        envelope[1] = 0x02;
        assert_eq!(
            open(&k, id, &ctx, &envelope),
            Err(Error::UnsupportedAlgorithm(2))
        );
    }

    #[test]
    fn truncated_envelopes_are_malformed() {
        let (k, id) = key();
        let ctx = chunk_context(1);
        let envelope = seal(&k, id, &ctx, b"");
        assert_eq!(envelope.len(), OVERHEAD);
        assert!(open(&k, id, &ctx, &envelope).is_ok());
        for len in 0..OVERHEAD {
            assert!(
                matches!(
                    open(&k, id, &ctx, &envelope[..len]),
                    Err(Error::Malformed(_))
                ),
                "length {len}"
            );
        }
    }
}
