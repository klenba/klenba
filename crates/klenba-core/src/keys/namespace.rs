use std::fmt;

use super::hkdf;
use crate::secret::Secret32;
use crate::{KeyId, NamespaceId, labels};

/// The secret of one namespace. Everything in the namespace is keyed from it.
pub struct NamespaceKey {
    namespace_id: NamespaceId,
    id: KeyId,
    secret: Secret32,
}

impl NamespaceKey {
    pub(crate) fn generate(namespace_id: NamespaceId) -> NamespaceKey {
        NamespaceKey {
            namespace_id,
            id: KeyId::random(),
            secret: Secret32::random(),
        }
    }

    pub(crate) fn from_parts(namespace_id: NamespaceId, id: KeyId, secret: Secret32) -> Self {
        NamespaceKey {
            namespace_id,
            id,
            secret,
        }
    }

    pub(crate) fn secret(&self) -> &Secret32 {
        &self.secret
    }

    pub fn namespace_id(&self) -> NamespaceId {
        self.namespace_id
    }

    pub fn id(&self) -> KeyId {
        self.id
    }

    /// Derives the four purpose-specific subkeys.
    pub fn subkeys(&self) -> NamespaceKeys {
        let ikm = self.secret.expose();
        NamespaceKeys {
            namespace_id: self.namespace_id,
            key_id: self.id,
            content: hkdf(ikm, labels::NAMESPACE_CONTENT),
            metadata: hkdf(ikm, labels::NAMESPACE_METADATA),
            name_tag: hkdf(ikm, labels::NAMESPACE_NAME_TAG),
            dedup: hkdf(ikm, labels::NAMESPACE_DEDUP),
        }
    }
}

impl fmt::Debug for NamespaceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamespaceKey")
            .field("namespace_id", &self.namespace_id)
            .field("id", &self.id)
            .field("secret", &self.secret)
            .finish()
    }
}

/// A namespace's subkeys, each used for exactly one purpose.
///
/// Envelopes made with these keys name the namespace key's ID in their header.
pub struct NamespaceKeys {
    pub(crate) namespace_id: NamespaceId,
    pub(crate) key_id: KeyId,
    /// Encrypts chunks.
    pub(crate) content: Secret32,
    /// Encrypts entry metadata.
    pub(crate) metadata: Secret32,
    /// Keys name tags.
    pub(crate) name_tag: Secret32,
    /// Keys chunk IDs and seeds the chunker.
    pub(crate) dedup: Secret32,
}

impl NamespaceKeys {
    pub fn namespace_id(&self) -> NamespaceId {
        self.namespace_id
    }

    pub fn key_id(&self) -> KeyId {
        self.key_id
    }
}

impl fmt::Debug for NamespaceKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamespaceKeys")
            .field("namespace_id", &self.namespace_id)
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn test_keys() -> NamespaceKeys {
        NamespaceKey::generate(NamespaceId::random()).subkeys()
    }

    #[test]
    fn subkeys_are_separated() {
        let key = NamespaceKey::generate(NamespaceId::random());
        let sub = key.subkeys();
        let all = [
            key.secret.expose(),
            sub.content.expose(),
            sub.metadata.expose(),
            sub.name_tag.expose(),
            sub.dedup.expose(),
        ];
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                assert_ne!(all[i], all[j], "keys {i} and {j}");
            }
        }
    }

    #[test]
    fn subkeys_are_stable() {
        let key = NamespaceKey::generate(NamespaceId::random());
        let copy = NamespaceKey::from_parts(key.namespace_id, key.id, key.secret.clone());
        let (a, b) = (key.subkeys(), copy.subkeys());
        assert_eq!(a.content.expose(), b.content.expose());
        assert_eq!(a.metadata.expose(), b.metadata.expose());
        assert_eq!(a.name_tag.expose(), b.name_tag.expose());
        assert_eq!(a.dedup.expose(), b.dedup.expose());
    }
}
