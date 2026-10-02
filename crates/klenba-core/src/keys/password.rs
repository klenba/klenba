use argon2::{Algorithm, Argon2, Params, Version};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use super::{AuthKey, hkdf};
use crate::secret::Secret32;
use crate::{Error, labels};

pub const SALT_LEN: usize = 16;

/// Argon2id cost parameters, stored per user so they can be raised later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argon2Params {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl Argon2Params {
    /// 64 MiB, 3 iterations, 4 lanes.
    pub const DEFAULT: Argon2Params = Argon2Params {
        memory_kib: 64 * 1024,
        iterations: 3,
        parallelism: 4,
    };

    /// The weakest parameters derivation accepts: 19 MiB, 2 iterations, 1 lane.
    pub const MINIMUM: Argon2Params = Argon2Params {
        memory_kib: 19 * 1024,
        iterations: 2,
        parallelism: 1,
    };

    /// The strongest parameters derivation accepts: 4 GiB, 64 iterations, 64 lanes. Far
    /// beyond any real setting, it stops a tampered bundle or prelogin answer from making a
    /// client allocate terabytes, or derive for hours.
    pub const MAXIMUM: Argon2Params = Argon2Params {
        memory_kib: 4 * 1024 * 1024,
        iterations: 64,
        parallelism: 64,
    };

    /// Refuses parameters weaker than [`Argon2Params::MINIMUM`], stronger than
    /// [`Argon2Params::MAXIMUM`], or unusable by Argon2id.
    pub fn check(&self) -> Result<(), Error> {
        let max = Self::MAXIMUM;
        if self.memory_kib > max.memory_kib
            || self.iterations > max.iterations
            || self.parallelism > max.parallelism
        {
            return Err(Error::InvalidParameters(format!(
                "parameters above the maximum of {} KiB, {} iterations and {} lanes",
                max.memory_kib, max.iterations, max.parallelism
            )));
        }
        let min = Self::MINIMUM;
        if self.memory_kib < min.memory_kib {
            return Err(Error::InvalidParameters(format!(
                "memory {} KiB is below the minimum {} KiB",
                self.memory_kib, min.memory_kib
            )));
        }
        if self.iterations < min.iterations {
            return Err(Error::InvalidParameters(format!(
                "{} iterations is below the minimum {}",
                self.iterations, min.iterations
            )));
        }
        if self.parallelism < min.parallelism {
            return Err(Error::InvalidParameters(format!(
                "parallelism {} is below the minimum {}",
                self.parallelism, min.parallelism
            )));
        }
        self.argon2().map(|_| ())
    }

    fn argon2(&self) -> Result<Argon2<'static>, Error> {
        let params = Params::new(self.memory_kib, self.iterations, self.parallelism, Some(32))
            .map_err(|e| Error::InvalidParameters(e.to_string()))?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
    }
}

impl Default for Argon2Params {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The two keys derived from a password: one to log in, one to unwrap the master key.
pub struct PasswordKeys {
    pub(crate) auth: AuthKey,
    pub(crate) kek: Secret32,
}

impl PasswordKeys {
    /// Stretches the password with Argon2id and splits the result with HKDF-SHA256.
    ///
    /// The password is normalized to Unicode NFC first, so the same password typed on
    /// different platforms derives the same keys.
    pub fn derive(
        password: &str,
        salt: &[u8; SALT_LEN],
        params: Argon2Params,
    ) -> Result<PasswordKeys, Error> {
        params.check()?;
        let normalized = Zeroizing::new(password.nfc().collect::<String>());
        let mut stretched = Zeroizing::new([0u8; 32]);
        params
            .argon2()?
            .hash_password_into(normalized.as_bytes(), salt, stretched.as_mut())
            .map_err(|e| Error::InvalidParameters(e.to_string()))?;
        Ok(PasswordKeys {
            auth: AuthKey(hkdf(stretched.as_ref(), labels::PASSWORD_AUTH)),
            kek: hkdf(stretched.as_ref(), labels::PASSWORD_KEK),
        })
    }

    /// The key that proves the password to the server.
    pub fn auth_key(&self) -> &AuthKey {
        &self.auth
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Tests use the cheapest accepted parameters; one test covers the defaults.
    pub(crate) const FAST: Argon2Params = Argon2Params::MINIMUM;

    #[test]
    fn derivation_is_deterministic() {
        let salt = [7; SALT_LEN];
        let a = PasswordKeys::derive("correct horse", &salt, FAST).unwrap();
        let b = PasswordKeys::derive("correct horse", &salt, FAST).unwrap();
        assert_eq!(a.auth.as_bytes(), b.auth.as_bytes());
        assert_eq!(a.kek.expose(), b.kek.expose());
    }

    #[test]
    fn salt_changes_everything() {
        let a = PasswordKeys::derive("correct horse", &[1; SALT_LEN], FAST).unwrap();
        let b = PasswordKeys::derive("correct horse", &[2; SALT_LEN], FAST).unwrap();
        assert_ne!(a.auth.as_bytes(), b.auth.as_bytes());
        assert_ne!(a.kek.expose(), b.kek.expose());
    }

    #[test]
    fn auth_key_and_kek_differ() {
        let keys = PasswordKeys::derive("pw", &[3; SALT_LEN], FAST).unwrap();
        assert_ne!(keys.auth.as_bytes(), keys.kek.expose());
    }

    #[test]
    fn password_is_normalized_to_nfc() {
        let salt = [4; SALT_LEN];
        let composed = PasswordKeys::derive("caf\u{e9}", &salt, FAST).unwrap();
        let decomposed = PasswordKeys::derive("cafe\u{301}", &salt, FAST).unwrap();
        assert_eq!(composed.kek.expose(), decomposed.kek.expose());
    }

    #[test]
    fn stored_parameters_are_honoured() {
        let salt = [5; SALT_LEN];
        let other = Argon2Params {
            memory_kib: 20 * 1024,
            ..FAST
        };
        let a = PasswordKeys::derive("pw", &salt, FAST).unwrap();
        let b = PasswordKeys::derive("pw", &salt, other).unwrap();
        assert_ne!(a.kek.expose(), b.kek.expose());
    }

    #[test]
    fn default_parameters_work() {
        assert_eq!(
            Argon2Params::DEFAULT,
            Argon2Params {
                memory_kib: 65536,
                iterations: 3,
                parallelism: 4
            }
        );
        assert!(PasswordKeys::derive("pw", &[6; SALT_LEN], Argon2Params::DEFAULT).is_ok());
    }

    #[test]
    fn parameters_above_the_ceiling_are_refused_before_any_work() {
        for huge in [
            Argon2Params {
                memory_kib: u32::MAX,
                ..FAST
            },
            Argon2Params {
                iterations: u32::MAX,
                ..FAST
            },
            Argon2Params {
                parallelism: 65,
                ..FAST
            },
        ] {
            assert!(
                matches!(huge.check(), Err(Error::InvalidParameters(_))),
                "{huge:?}"
            );
        }
        assert!(Argon2Params::MAXIMUM.check().is_ok());
    }

    #[test]
    fn weak_parameters_are_refused() {
        for weak in [
            Argon2Params {
                memory_kib: 19 * 1024 - 1,
                ..FAST
            },
            Argon2Params {
                iterations: 1,
                ..FAST
            },
            Argon2Params {
                parallelism: 0,
                ..FAST
            },
        ] {
            assert!(
                matches!(
                    PasswordKeys::derive("pw", &[0; SALT_LEN], weak),
                    Err(Error::InvalidParameters(_))
                ),
                "{weak:?}"
            );
        }
    }
}
