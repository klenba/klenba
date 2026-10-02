use std::fmt;

use crate::{KeyId, NamespaceId};

/// Everything that can go wrong in the core format.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The authentication tag did not verify: wrong key, wrong context, or altered data.
    Integrity,
    /// The envelope was encrypted under a different key than the one supplied.
    KeyMismatch { expected: KeyId, found: KeyId },
    /// The envelope uses a format version this reader does not know.
    UnsupportedVersion(u8),
    /// The envelope uses an algorithm this reader does not know.
    UnsupportedAlgorithm(u8),
    /// The input is structurally invalid.
    Malformed(String),
    /// Key-derivation parameters are weaker than the minimum or otherwise unusable.
    InvalidParameters(String),
    /// The password or recovery key is wrong.
    Authentication,
    /// A recovery key was entered incorrectly.
    MistypedRecoveryKey(RecoveryKeyProblem),
    /// The key bundle is in a version this reader does not know: a newer klenba wrote it.
    UnsupportedBundleVersion(u64),
    /// The key bundle holds no key for this namespace.
    NoNamespaceKey(NamespaceId),
}

/// Why a typed recovery key could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryKeyProblem {
    /// A recovery key has exactly 24 words.
    WordCount(usize),
    /// The word at this 1-based position is not in the word list.
    UnknownWord { position: usize },
    /// Every word is valid but the checksum does not match, so at least one is wrong.
    Checksum,
}

impl Error {
    pub(crate) fn malformed(message: impl Into<String>) -> Self {
        Error::Malformed(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Integrity => f.write_str("integrity check failed: wrong key or altered data"),
            Error::KeyMismatch { expected, found } => {
                write!(
                    f,
                    "key mismatch: expected key {expected}, envelope uses {found}"
                )
            }
            Error::UnsupportedVersion(v) => write!(f, "unsupported format version {v:#04x}"),
            Error::UnsupportedAlgorithm(a) => write!(f, "unsupported algorithm {a:#04x}"),
            Error::Malformed(m) => write!(f, "malformed input: {m}"),
            Error::InvalidParameters(m) => write!(f, "invalid key derivation parameters: {m}"),
            Error::Authentication => f.write_str("wrong password or recovery key"),
            Error::MistypedRecoveryKey(p) => write!(f, "recovery key mistyped: {p}"),
            Error::UnsupportedBundleVersion(v) => write!(
                f,
                "the key bundle is in version {v}, which this klenba cannot read: update klenba"
            ),
            Error::NoNamespaceKey(ns) => {
                write!(f, "the key bundle holds no key for namespace {ns}")
            }
        }
    }
}

impl fmt::Display for RecoveryKeyProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecoveryKeyProblem::WordCount(n) => write!(f, "expected 24 words, got {n}"),
            RecoveryKeyProblem::UnknownWord { position } => {
                write!(f, "word {position} is not a recovery key word")
            }
            RecoveryKeyProblem::Checksum => {
                f.write_str("the words do not form a valid recovery key; check each word")
            }
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_has_a_clear_message() {
        let id = KeyId::from_bytes([0xab; 16]);
        let other = KeyId::from_bytes([0xcd; 16]);
        let cases = [
            (
                Error::Integrity,
                "integrity check failed: wrong key or altered data",
            ),
            (
                Error::KeyMismatch {
                    expected: id,
                    found: other,
                },
                "key mismatch: expected key abababababababababababababababab, envelope uses cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd",
            ),
            (
                Error::UnsupportedVersion(2),
                "unsupported format version 0x02",
            ),
            (Error::UnsupportedAlgorithm(9), "unsupported algorithm 0x09"),
            (Error::malformed("truncated"), "malformed input: truncated"),
            (
                Error::InvalidParameters("memory below 19456 KiB".into()),
                "invalid key derivation parameters: memory below 19456 KiB",
            ),
            (Error::Authentication, "wrong password or recovery key"),
            (
                Error::MistypedRecoveryKey(RecoveryKeyProblem::WordCount(23)),
                "recovery key mistyped: expected 24 words, got 23",
            ),
            (
                Error::MistypedRecoveryKey(RecoveryKeyProblem::UnknownWord { position: 5 }),
                "recovery key mistyped: word 5 is not a recovery key word",
            ),
            (
                Error::MistypedRecoveryKey(RecoveryKeyProblem::Checksum),
                "recovery key mistyped: the words do not form a valid recovery key; check each word",
            ),
            (
                Error::UnsupportedBundleVersion(9),
                "the key bundle is in version 9, which this klenba cannot read: update klenba",
            ),
            (
                Error::NoNamespaceKey(NamespaceId::from_bytes([0xab; 16])),
                "the key bundle holds no key for namespace abababababababababababababababab",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }
}
