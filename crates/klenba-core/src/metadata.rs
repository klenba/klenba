//! Entry metadata: what the server must not see about a file or folder.

use crate::cbor::{self, Value};
use crate::envelope::{self, Context};
use crate::keys::NamespaceKeys;
use crate::types::Entry;
use crate::{EntryId, Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

impl EntryKind {
    fn as_str(self) -> &'static str {
        match self {
            EntryKind::File => "file",
            EntryKind::Dir => "dir",
        }
    }
}

/// The metadata of one revision of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMetadata {
    /// The name exactly as the user wrote it (not normalized).
    pub name: String,
    pub kind: EntryKind,
    /// Size in bytes; always 0 for folders.
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    /// Always false for folders.
    pub executable: bool,
}

impl EntryMetadata {
    pub fn file(name: impl Into<String>, size: u64, mtime_ns: i64, executable: bool) -> Self {
        EntryMetadata {
            name: name.into(),
            kind: EntryKind::File,
            size,
            mtime_ns,
            executable,
        }
    }

    pub fn dir(name: impl Into<String>, mtime_ns: i64) -> Self {
        EntryMetadata {
            name: name.into(),
            kind: EntryKind::Dir,
            size: 0,
            mtime_ns,
            executable: false,
        }
    }

    fn check(&self) -> Result<(), Error> {
        if self.kind == EntryKind::Dir && (self.size != 0 || self.executable) {
            return Err(Error::malformed(
                "folder metadata must have size 0 and executable false",
            ));
        }
        Ok(())
    }

    /// Deterministic CBOR.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.check()?;
        Ok(cbor::encode(&Value::map([
            ("name", Value::text(&self.name)),
            ("kind", Value::text(self.kind.as_str())),
            ("size", Value::Uint(self.size)),
            ("mtime_ns", Value::int(self.mtime_ns)),
            ("executable", Value::Bool(self.executable)),
        ])))
    }

    /// Reads metadata, ignoring fields it does not know.
    pub fn decode(bytes: &[u8]) -> Result<EntryMetadata, Error> {
        let mut f = cbor::decode(bytes)?.into_fields("metadata")?;
        let kind = match f.required("kind")?.into_text("kind")?.as_str() {
            "file" => EntryKind::File,
            "dir" => EntryKind::Dir,
            other => return Err(Error::malformed(format!("unknown entry kind `{other}`"))),
        };
        let metadata = EntryMetadata {
            name: f.required("name")?.into_text("name")?,
            kind,
            size: f.required("size")?.into_u64("size")?,
            mtime_ns: f.required("mtime_ns")?.into_i64("mtime_ns")?,
            executable: f.required("executable")?.into_bool("executable")?,
        };
        metadata.check()?;
        // Every reader would otherwise have to remember to check it.
        crate::naming::validate(&metadata.name)
            .map_err(|e| Error::malformed(format!("invalid entry name: {e}")))?;
        Ok(metadata)
    }

    /// Encrypts with the namespace metadata key, bound to this entry and revision.
    pub fn encrypt(
        &self,
        keys: &NamespaceKeys,
        entry_id: EntryId,
        rev: u64,
    ) -> Result<Vec<u8>, Error> {
        let plaintext = zeroize::Zeroizing::new(self.encode()?);
        Ok(envelope::seal(
            &keys.metadata,
            keys.key_id,
            &context(keys, entry_id, rev),
            &plaintext,
        ))
    }

    pub fn decrypt(
        keys: &NamespaceKeys,
        entry_id: EntryId,
        rev: u64,
        envelope: &[u8],
    ) -> Result<EntryMetadata, Error> {
        let plaintext = envelope::open(
            &keys.metadata,
            keys.key_id,
            &context(keys, entry_id, rev),
            envelope,
        )?;
        EntryMetadata::decode(&plaintext)
    }

    /// Decrypts an entry's current metadata and checks it against the kind the server
    /// sees. A mismatch means the entry was tampered with or mangled: an integrity error.
    pub fn decrypt_for_entry(keys: &NamespaceKeys, entry: &Entry) -> Result<EntryMetadata, Error> {
        let current = &entry.current;
        let metadata = EntryMetadata::decrypt(
            keys,
            entry.entry_id,
            current.rev,
            &current.encrypted_metadata,
        )?;
        if metadata.kind != entry.kind || current.kind != entry.kind {
            return Err(Error::Integrity);
        }
        Ok(metadata)
    }
}

fn context(keys: &NamespaceKeys, entry_id: EntryId, rev: u64) -> Context {
    Context::Metadata {
        namespace_id: keys.namespace_id,
        entry_id,
        rev,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NameTag;
    use crate::keys::namespace::tests::test_keys;
    use crate::types::Revision;

    fn entry_with(keys: &NamespaceKeys, plaintext_kind: EntryKind, meta: &EntryMetadata) -> Entry {
        let entry_id = EntryId::random();
        Entry {
            namespace_id: keys.namespace_id(),
            entry_id,
            parent_id: EntryId::ROOT,
            kind: plaintext_kind,
            name_tag: NameTag::from_bytes([0; 32]),
            current: Revision {
                rev: 3,
                kind: plaintext_kind,
                encrypted_metadata: meta.encrypt(keys, entry_id, 3).unwrap(),
                chunks: Vec::new(),
            },
            deleted: false,
        }
    }

    #[test]
    fn a_name_no_entry_can_have_is_refused_when_read() {
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            let encoded = EntryMetadata::dir(bad, 1).encode().unwrap();
            assert!(
                matches!(EntryMetadata::decode(&encoded), Err(Error::Malformed(_))),
                "{bad:?}"
            );
        }
        let fine = EntryMetadata::dir("Photos", 1).encode().unwrap();
        assert!(EntryMetadata::decode(&fine).is_ok());
    }

    #[test]
    fn consistent_kind_is_accepted() {
        let keys = test_keys();
        let dir = EntryMetadata::dir("Photos", 1);
        let entry = entry_with(&keys, EntryKind::Dir, &dir);
        assert_eq!(
            EntryMetadata::decrypt_for_entry(&keys, &entry).unwrap(),
            dir
        );
    }

    #[test]
    fn mismatched_kind_is_an_integrity_error() {
        let keys = test_keys();
        let dir = EntryMetadata::dir("Photos", 1);
        let entry = entry_with(&keys, EntryKind::File, &dir);
        assert_eq!(
            EntryMetadata::decrypt_for_entry(&keys, &entry),
            Err(Error::Integrity)
        );
    }

    fn sample() -> EntryMetadata {
        EntryMetadata::file("README.md", 1234, 1_727_000_000_123_456_789, true)
    }

    #[test]
    fn encoding_is_deterministic_and_documented() {
        let encoded = sample().encode().unwrap();
        assert_eq!(encoded, sample().encode().unwrap());
        // Keys sorted by encoded bytes: kind, name, size, mtime_ns, executable.
        assert_eq!(
            hex::encode(&encoded),
            "a5646b696e646466696c65646e616d6569524541444d452e6d646473697a651904d2\
             686d74696d655f6e731b17f789599e754d156a65786563757461626c65f5"
        );
    }

    #[test]
    fn round_trip_keeps_the_original_name() {
        let keys = test_keys();
        let entry = EntryId::random();
        let sealed = sample().encrypt(&keys, entry, 7).unwrap();
        let back = EntryMetadata::decrypt(&keys, entry, 7, &sealed).unwrap();
        assert_eq!(back, sample());
        assert_eq!(back.name, "README.md");
    }

    #[test]
    fn negative_times_and_folders() {
        let old = EntryMetadata::file("old", 0, -86_400_000_000_000, false);
        assert_eq!(EntryMetadata::decode(&old.encode().unwrap()).unwrap(), old);
        let dir = EntryMetadata::dir("Photos", 5);
        assert_eq!(EntryMetadata::decode(&dir.encode().unwrap()).unwrap(), dir);
        let bad = EntryMetadata {
            size: 3,
            ..EntryMetadata::dir("x", 0)
        };
        assert!(bad.encode().is_err());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let with_extra = cbor::encode(&Value::map([
            ("name", Value::text("a")),
            ("kind", Value::text("file")),
            ("size", Value::Uint(1)),
            ("mtime_ns", Value::int(2)),
            ("executable", Value::Bool(false)),
            ("xattrs", Value::Array(vec![])),
        ]));
        assert_eq!(
            EntryMetadata::decode(&with_extra).unwrap(),
            EntryMetadata::file("a", 1, 2, false)
        );
    }

    #[test]
    fn missing_or_mistyped_fields_are_malformed() {
        let missing_name = cbor::encode(&Value::map([
            ("kind", Value::text("file")),
            ("size", Value::Uint(1)),
            ("mtime_ns", Value::int(2)),
            ("executable", Value::Bool(false)),
        ]));
        let err = EntryMetadata::decode(&missing_name).unwrap_err();
        assert_eq!(err, Error::malformed("missing required field `name`"));
        let wrong_type = cbor::encode(&Value::map([
            ("name", Value::Uint(5)),
            ("kind", Value::text("file")),
            ("size", Value::Uint(1)),
            ("mtime_ns", Value::int(2)),
            ("executable", Value::Bool(false)),
        ]));
        assert!(matches!(
            EntryMetadata::decode(&wrong_type),
            Err(Error::Malformed(_))
        ));
    }

    #[test]
    fn bound_to_entry_and_revision() {
        let keys = test_keys();
        let entry = EntryId::random();
        let sealed = sample().encrypt(&keys, entry, 6).unwrap();
        assert_eq!(
            EntryMetadata::decrypt(&keys, entry, 7, &sealed),
            Err(Error::Integrity)
        );
        assert_eq!(
            EntryMetadata::decrypt(&keys, EntryId::random(), 6, &sealed),
            Err(Error::Integrity)
        );
    }

    #[test]
    fn nothing_is_readable_without_the_key() {
        let keys = test_keys();
        let meta = EntryMetadata::file("secret-plans.txt", 987_654, 42, false);
        let sealed = meta.encrypt(&keys, EntryId::random(), 1).unwrap();
        let plaintext = meta.encode().unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"secret"));
        assert!(!sealed.windows(plaintext.len()).any(|w| w == plaintext));
        assert!(EntryMetadata::decrypt(&test_keys(), EntryId::random(), 1, &sealed).is_err());
    }
}
