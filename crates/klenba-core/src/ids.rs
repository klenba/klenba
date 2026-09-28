use std::fmt;

use crate::random;

macro_rules! byte_id {
    ($(#[$doc:meta])* $name:ident, $len:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            pub const LEN: usize = $len;

            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }

            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }

            /// Lowercase hexadecimal, as used in `Display`.
            pub fn to_hex(&self) -> String {
                self.0.iter().map(|b| format!("{b:02x}")).collect()
            }

            /// Parses lowercase or uppercase hexadecimal of exactly the right length.
            pub fn from_hex(s: &str) -> Option<Self> {
                if s.len() != $len * 2 || !s.is_ascii() {
                    return None;
                }
                let mut bytes = [0u8; $len];
                for (i, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
                }
                Some(Self(bytes))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_hex())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.to_hex())
            }
        }
    };
}

macro_rules! random_id {
    ($name:ident) => {
        impl $name {
            /// A new random identifier from the secure random source.
            pub fn random() -> Self {
                Self(random::array())
            }
        }
    };
}

byte_id!(
    /// Identifies a key. Every envelope names the key it was encrypted under.
    KeyId, 16
);
byte_id!(
    /// Identifies a file or folder. Stays the same across renames and moves.
    EntryId, 16
);
byte_id!(
    /// Identifies a namespace: one tree of entries with its own journal.
    NamespaceId, 16
);
byte_id!(
    /// Identifies a user account.
    UserId, 16
);
byte_id!(
    /// Opaque chunk identifier: a keyed hash of the chunk's plaintext.
    ChunkId, 32
);
byte_id!(
    /// Opaque tag that is equal for equal names in the same folder, and reveals nothing else.
    NameTag, 32
);

random_id!(KeyId);
random_id!(EntryId);
random_id!(NamespaceId);
random_id!(UserId);

impl EntryId {
    /// The root folder of every namespace.
    pub const ROOT: EntryId = EntryId([0; 16]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let id = KeyId::random();
        assert_eq!(KeyId::from_hex(&id.to_hex()), Some(id));
        assert_eq!(KeyId::from_hex("abc"), None);
        assert_eq!(KeyId::from_hex(&"zz".repeat(16)), None);
    }

    #[test]
    fn random_ids_differ() {
        assert_ne!(EntryId::random(), EntryId::random());
    }

    #[test]
    fn root_is_all_zero() {
        assert_eq!(EntryId::ROOT.as_bytes(), &[0u8; 16]);
        assert_eq!(
            format!("{:?}", EntryId::ROOT),
            format!("EntryId({})", "00".repeat(16))
        );
    }
}
