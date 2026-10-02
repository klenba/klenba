//! The key hierarchy.
//!
//! ```text
//! password --Argon2id--> stretched --HKDF--> password auth key (to the server)
//!                                     \----> password KEK --+
//! recovery key -------------------HKDF--> recovery auth key |
//!                                     \--> recovery KEK ----+--wraps--> master key
//!                                                                          |
//!                                      namespace key <---------wraps-------+
//!                                      X25519 private key <----wraps-------+
//! namespace key --HKDF--> content, metadata, name-tag and dedup subkeys
//! ```

pub(crate) mod bundle;
pub(crate) mod namespace;
pub(crate) mod password;
pub(crate) mod recovery;

use std::fmt;

use hkdf::Hkdf;
use sha2::Sha256;

pub use bundle::{
    KeyBundle, NewAccount, PasswordSlot, RecoverySlot, WrappedKeyPair, WrappedNamespaceKey,
    create_account,
};
pub use namespace::{NamespaceKey, NamespaceKeys};
pub use password::{Argon2Params, PasswordKeys, SALT_LEN};
pub use recovery::{RecoveryKey, WORD_COUNT};

use crate::secret::Secret32;
use crate::{KeyId, UserId};

/// Proves knowledge of a password or recovery key to the server.
///
/// It cannot decrypt anything. The client sends it; the server stores only a hash of it.
pub struct AuthKey(Secret32);

impl AuthKey {
    /// The bytes to send to the server.
    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.expose()
    }
}

impl fmt::Debug for AuthKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthKey(<redacted>)")
    }
}

/// The root of a user's keys. Wraps their namespace keys and private key.
pub struct MasterKey {
    user_id: UserId,
    id: KeyId,
    secret: Secret32,
}

impl MasterKey {
    pub fn id(&self) -> KeyId {
        self.id
    }

    pub fn user_id(&self) -> UserId {
        self.user_id
    }

    /// The key's bytes, for a device's own key storage (its keychain) only, so it can
    /// work without asking for the password. Erased from memory when dropped.
    pub fn to_storage_bytes(&self) -> zeroize::Zeroizing<[u8; 32]> {
        zeroize::Zeroizing::new(*self.secret.expose())
    }

    /// Rebuilds a master key from [`MasterKey::to_storage_bytes`], its key ID and user ID.
    pub fn from_storage_bytes(user_id: UserId, id: KeyId, bytes: &[u8; 32]) -> MasterKey {
        MasterKey {
            user_id,
            id,
            secret: Secret32::from_slice(bytes).expect("32 bytes"),
        }
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasterKey")
            .field("user_id", &self.user_id)
            .field("id", &self.id)
            .field("secret", &self.secret)
            .finish()
    }
}

/// The user's X25519 private key. Generated at signup, reserved for sharing.
pub struct PrivateKey {
    id: KeyId,
    secret: Secret32,
}

impl PrivateKey {
    pub fn id(&self) -> KeyId {
        self.id
    }

    pub fn public_key(&self) -> [u8; 32] {
        public_key_of(&self.secret)
    }
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateKey")
            .field("id", &self.id)
            .field("secret", &self.secret)
            .finish()
    }
}

pub(crate) fn public_key_of(secret: &Secret32) -> [u8; 32] {
    let secret = x25519_dalek::StaticSecret::from(*secret.expose());
    x25519_dalek::PublicKey::from(&secret).to_bytes()
}

/// HKDF-SHA256 with no salt, expanding `ikm` under `label` into a 32-byte key.
fn hkdf(ikm: &[u8], label: &str) -> Secret32 {
    let mut out = Secret32::zeroed();
    Hkdf::<Sha256>::new(None, ikm)
        .expand(label.as_bytes(), out.expose_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 5869, test case 3: SHA-256, no salt, no info. The first 32 bytes of its OKM.
    #[test]
    fn hkdf_matches_rfc_5869() {
        let okm = hkdf(&[0x0b; 22], "");
        assert_eq!(
            hex::encode(okm.expose()),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d"
        );
    }

    #[test]
    fn debug_output_hides_key_bytes() {
        let secret = Secret32::from_slice(&[0x42; 32]).unwrap();
        let master = MasterKey {
            user_id: UserId::from_bytes([1; 16]),
            id: KeyId::from_bytes([2; 16]),
            secret: secret.clone(),
        };
        let auth = AuthKey(secret.clone());
        let private = PrivateKey {
            id: KeyId::from_bytes([3; 16]),
            secret,
        };
        let printed = format!("{master:?} {auth:?} {private:?} {master:#?}");
        assert!(printed.contains("<redacted>"));
        assert!(!printed.contains("42"), "{printed}");
        assert!(!printed.contains("66"), "{printed}");
    }
}
