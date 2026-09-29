//! Data the client and server exchange. How it travels is up to the sync protocol;
//! these types only fix what it contains.

pub use crate::keys::{KeyBundle, PasswordSlot, RecoverySlot, WrappedKeyPair, WrappedNamespaceKey};
pub use crate::metadata::EntryKind;
use crate::{ChunkId, EntryId, NameTag, NamespaceId};

/// A chunk as referenced by a file revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkRef {
    pub id: ChunkId,
    /// Length of the chunk's encrypted envelope, in bytes.
    pub encrypted_len: u32,
}

/// One version of an entry, as the server sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// Increases by one with every change to the entry.
    pub rev: u64,
    /// Never changes over an entry's life. Also inside the encrypted metadata, where
    /// clients check it matches (see [`crate::metadata::EntryMetadata::decrypt_for_entry`]).
    pub kind: EntryKind,
    /// [`crate::metadata::EntryMetadata`], encrypted and bound to the entry and `rev`.
    pub encrypted_metadata: Vec<u8>,
    /// The file's chunks in order. Empty for folders and empty files.
    pub chunks: Vec<ChunkRef>,
}

/// A file or folder, as the server sees it: opaque IDs and ciphertext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub namespace_id: NamespaceId,
    pub entry_id: EntryId,
    /// [`EntryId::ROOT`] for entries at the top of the namespace.
    pub parent_id: EntryId,
    /// Visible to the server so it can enforce tree rules: only folders have children,
    /// only files have chunks.
    pub kind: EntryKind,
    /// Unique among the live entries in the same folder.
    pub name_tag: NameTag,
    pub current: Revision,
    pub deleted: bool,
}
