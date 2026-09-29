//! The trees sync compares: what was last agreed (synced), what the server has now
//! (remote), and what is on disk now (local). Plain data, no I/O.

use std::collections::{HashMap, HashSet};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use unicode_normalization::UnicodeNormalization;

/// What a file holds: its size, executable bit and chunk list. Two files with the same
/// content have the same chunk IDs (within one namespace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub size: u64,
    pub exec: bool,
    pub chunks: Vec<ChunkRef>,
}

/// An entry's position and content, as one side sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: EntryId,
    pub parent: EntryId,
    pub name: String,
    pub kind: EntryKind,
    pub mtime_ns: i64,
    /// `None` for folders.
    pub content: Option<Content>,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }

    /// Same place in the tree, with names compared in Unicode NFC: a name macOS reports
    /// decomposed is the same name, while a change of case is a rename.
    pub fn same_place(&self, other: &Node) -> bool {
        self.parent == other.parent
            && (self.name == other.name || nfc(&self.name) == nfc(&other.name))
    }

    /// Same place with exactly the same spelling (a case-only rename is a change).
    pub fn same_position_exact(&self, other: &Node) -> bool {
        self.parent == other.parent && self.name == other.name
    }
}

/// What a local file looked like: enough to tell, without reading it, whether it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub size: u64,
    pub mtime_ns: i64,
    pub inode: u64,
}

/// A row of the synced tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedNode {
    pub node: Node,
    pub rev: u64,
    pub fingerprint: Option<Fingerprint>,
    /// The inode a download for this entry may have just put on disk: written before the
    /// download's rename, so the file is recognised even if the run stops right after it.
    /// It identifies the file only; it says nothing about its content.
    pub pending_inode: Option<u64>,
}

/// A row of the remote tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNode {
    pub node: Node,
    pub rev: u64,
}

/// The server's tree as pulled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteTree {
    pub live: HashMap<EntryId, RemoteNode>,
    /// Entries the server has deleted.
    pub deleted: HashSet<EntryId>,
    /// Entries whose metadata could not be read; they are never applied.
    pub unreadable: HashSet<EntryId>,
}

fn nfc(name: &str) -> String {
    name.nfc().collect()
}

pub type SyncedTree = HashMap<EntryId, SyncedNode>;

/// The relative path of `id` in a tree given by `parent_and_name`, or `None` if the chain
/// is broken or loops.
pub fn path_of(
    id: EntryId,
    parent_and_name: impl Fn(EntryId) -> Option<(EntryId, String)>,
) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = id;
    for _ in 0..10_000 {
        if current == EntryId::ROOT {
            parts.reverse();
            return Some(parts);
        }
        let (parent, name) = parent_and_name(current)?;
        parts.push(name);
        current = parent;
    }
    None
}
