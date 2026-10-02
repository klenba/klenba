use std::fmt;

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use super::{AuthKey, hkdf};
use crate::secret::Secret32;
use crate::{Error, RecoveryKeyProblem, labels};

/// A recovery key is always shown as this many words.
pub const WORD_COUNT: usize = 24;

/// The 256-bit recovery key: the only way into an account without its password.
///
/// Shown to the user once, as 24 words from the BIP39 English word list (the last word
/// carries a checksum). Only the encoding comes from BIP39; there is no seed derivation.
pub struct RecoveryKey(Secret32);

impl RecoveryKey {
    pub(crate) fn generate() -> RecoveryKey {
        RecoveryKey(Secret32::random())
    }

    /// The 24 words to show the user. Each is a word of the BIP39 list; which ones is the
    /// secret, so a string made from them belongs in [`RecoveryKey::phrase`].
    pub fn to_words(&self) -> Vec<&'static str> {
        let mnemonic = Mnemonic::from_entropy_in(Language::English, self.0.expose())
            .expect("32 bytes is valid BIP39 entropy");
        mnemonic.words().collect()
    }

    /// The 24 words, separated by spaces, in memory that is erased when dropped.
    pub fn phrase(&self) -> Zeroizing<String> {
        Zeroizing::new(self.to_words().join(" "))
    }

    /// Reads a typed recovery key.
    ///
    /// Lenient about case and whitespace, and accepts any prefix of a word that is at
    /// least 4 letters long (every word is unique in its first 4 letters).
    pub fn parse(input: &str) -> Result<RecoveryKey, Error> {
        let mistyped = Error::MistypedRecoveryKey;
        let tokens: Vec<Zeroizing<String>> = input
            .split_whitespace()
            .map(|t| Zeroizing::new(t.to_lowercase()))
            .collect();
        if tokens.len() != WORD_COUNT {
            return Err(mistyped(RecoveryKeyProblem::WordCount(tokens.len())));
        }
        let mut words = Vec::with_capacity(WORD_COUNT);
        for (i, token) in tokens.iter().enumerate() {
            let word = resolve_word(token).ok_or(mistyped(RecoveryKeyProblem::UnknownWord {
                position: i + 1,
            }))?;
            words.push(word);
        }
        let phrase = Zeroizing::new(words.join(" "));
        let mnemonic =
            Mnemonic::parse_in_normalized(Language::English, &phrase).map_err(|e| match e {
                bip39::Error::InvalidChecksum => mistyped(RecoveryKeyProblem::Checksum),
                other => Error::malformed(format!("unexpected recovery key error: {other}")),
            })?;
        let (entropy, len) = mnemonic.to_entropy_array();
        let entropy = Zeroizing::new(entropy);
        let secret = Secret32::from_slice(&entropy[..len])
            .ok_or_else(|| Error::malformed("recovery key does not encode 32 bytes"))?;
        Ok(RecoveryKey(secret))
    }

    /// The key that proves the recovery key to the server, e.g. to reset a password.
    pub fn auth_key(&self) -> AuthKey {
        AuthKey(hkdf(self.0.expose(), labels::RECOVERY_AUTH))
    }

    pub(crate) fn kek(&self) -> Secret32 {
        hkdf(self.0.expose(), labels::RECOVERY_KEK)
    }

    #[cfg(test)]
    pub(crate) fn from_secret(secret: Secret32) -> RecoveryKey {
        RecoveryKey(secret)
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(<redacted>)")
    }
}

fn resolve_word(token: &str) -> Option<&'static str> {
    let language = Language::English;
    if let Some(index) = language.find_word(token) {
        return Some(language.word_list()[usize::from(index)]);
    }
    if token.chars().count() < 4 {
        return None;
    }
    let mut matches = language.words_by_prefix_iter(token);
    match (matches.next(), matches.next()) {
        (Some(word), None) => Some(word),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::password::{PasswordKeys, tests::FAST};

    fn sample() -> RecoveryKey {
        RecoveryKey::from_secret(Secret32::from_slice(&[0x7f; 32]).unwrap())
    }

    #[test]
    fn encodes_as_24_words_and_round_trips() {
        let key = RecoveryKey::generate();
        let words = key.to_words();
        assert_eq!(words.len(), 24);
        let parsed = RecoveryKey::parse(&words.join(" ")).unwrap();
        assert_eq!(parsed.0.expose(), key.0.expose());
    }

    #[test]
    fn matches_the_bip39_reference_encoding() {
        // BIP39 test vector: 32 bytes of 0x7f.
        let expected = "legal winner thank year wave sausage worth useful legal winner thank year \
                        wave sausage worth useful legal winner thank year wave sausage worth title";
        assert_eq!(sample().to_words().join(" "), expected);
    }

    #[test]
    fn parsing_is_lenient() {
        let words = sample().to_words();
        let shouty = format!("  {}\n", words.join("   ").to_uppercase());
        let prefixes: Vec<String> = words.iter().map(|w| w.chars().take(4).collect()).collect();
        let mixed: Vec<String> = words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                if i % 2 == 0 {
                    w.to_string()
                } else {
                    w[..w.len().min(5)].to_string()
                }
            })
            .collect();
        for input in [shouty, prefixes.join(" "), mixed.join("\t")] {
            let parsed = RecoveryKey::parse(&input).unwrap();
            assert_eq!(parsed.0.expose(), &[0x7f; 32], "{input}");
        }
    }

    #[test]
    fn substituted_word_is_a_checksum_error() {
        let mut words = sample().to_words();
        words[3] = if words[3] == "abandon" {
            "ability"
        } else {
            "abandon"
        };
        assert_eq!(
            RecoveryKey::parse(&words.join(" ")).unwrap_err(),
            Error::MistypedRecoveryKey(RecoveryKeyProblem::Checksum)
        );
    }

    #[test]
    fn unknown_words_and_counts_are_reported() {
        let mut words: Vec<String> = sample().to_words().iter().map(|w| w.to_string()).collect();
        assert_eq!(
            RecoveryKey::parse(&words[..23].join(" ")).unwrap_err(),
            Error::MistypedRecoveryKey(RecoveryKeyProblem::WordCount(23))
        );
        words[9] = "klenba".into();
        assert_eq!(
            RecoveryKey::parse(&words.join(" ")).unwrap_err(),
            Error::MistypedRecoveryKey(RecoveryKeyProblem::UnknownWord { position: 10 })
        );
        // Three letters is too short to be a prefix ("zer" would otherwise mean "zero").
        words[9] = "zer".into();
        assert_eq!(
            RecoveryKey::parse(&words.join(" ")).unwrap_err(),
            Error::MistypedRecoveryKey(RecoveryKeyProblem::UnknownWord { position: 10 })
        );
    }

    #[test]
    fn recovery_keys_differ_from_password_keys() {
        let recovery = sample();
        let password = PasswordKeys::derive("pw", &[1; 16], FAST).unwrap();
        let keys = [
            *recovery.auth_key().as_bytes(),
            *recovery.kek().expose(),
            *password.auth.as_bytes(),
            *password.kek.expose(),
        ];
        for i in 0..keys.len() {
            for j in i + 1..keys.len() {
                assert_ne!(keys[i], keys[j], "keys {i} and {j}");
            }
        }
    }
}
