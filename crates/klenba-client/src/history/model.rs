//! The account's history as this computer keeps it: every revision, decrypted.

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_protocol::DeviceId;

use crate::sync::model::Content;

/// One revision from the revision feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// The sequence value of the operation that saved it: the order of all revisions.
    pub seq: u64,
    pub id: EntryId,
    pub rev: u64,
    /// Where the entry was: for a deletion, where it was when deleted.
    pub parent: EntryId,
    pub kind: EntryKind,
    /// When it was saved, in Unix seconds by the server's clock.
    pub saved_at: i64,
    /// The device that saved it, when the server knows.
    pub device: Option<DeviceId>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// The entry as it was then: its name and, for a file, its content.
    Live {
        name: String,
        mtime_ns: i64,
        content: Option<Content>,
    },
    /// The entry was deleted.
    Deleted,
    /// Its metadata could not be read: never shown by name, never restored.
    Unreadable,
}
