//! The versions of whatever has been at a path, for `klenba history <file>`.

use std::collections::{HashMap, HashSet};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_protocol::DeviceId;

use super::model::{Body, Revision};
use super::tree::Tree;

/// A revision that changed a file's content, size, modification time or executable bit
/// (or could not be read, so nobody can tell).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Counted from the oldest, from 1, so a number never changes as versions arrive.
    pub number: usize,
    pub revision: Revision,
}

/// Something that happened to one of the files that is not a new version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub seq: u64,
    pub saved_at: i64,
    pub device: Option<DeviceId>,
    pub what: NoteKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteKind {
    /// Renamed or moved, to this path.
    Moved(Vec<String>),
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHistory {
    /// Oldest first.
    pub versions: Vec<Version>,
    /// Oldest first.
    pub notes: Vec<Note>,
    /// The number of the version at the path now; none when nothing is there now.
    pub current: Option<usize>,
}

/// What kind of thing is at `path` now, or was there last. None if nothing ever was.
pub fn kind_at(history: &[Revision], path: &[String]) -> Option<EntryKind> {
    if path.is_empty() {
        return Some(EntryKind::Dir);
    }
    let mut tree = Tree::default();
    let mut last = None;
    for r in history {
        tree.apply(r);
        if let Some(r) = tree.find(path).and_then(|id| tree.get(id)) {
            last = Some(r.kind);
        }
    }
    last
}

/// The versions of every file that was ever at `path`, and their renames and deletions.
/// None if no file was ever there.
pub fn file_history(history: &[Revision], path: &[String]) -> Option<FileHistory> {
    // Which files were ever at the path, after any revision.
    let mut tree = Tree::default();
    let mut files = HashSet::new();
    for r in history {
        tree.apply(r);
        if let Some(at) = tree.find(path).and_then(|id| tree.get(id))
            && at.kind == EntryKind::File
        {
            files.insert(at.id);
        }
    }
    if files.is_empty() {
        return None;
    }
    let now_at = tree.find(path);

    let mut tree = Tree::default();
    let mut previous: HashMap<EntryId, Revision> = HashMap::new();
    let mut latest_version: HashMap<EntryId, usize> = HashMap::new();
    let mut out = FileHistory {
        versions: Vec::new(),
        notes: Vec::new(),
        current: None,
    };
    for r in history {
        tree.apply(r);
        if !files.contains(&r.id) {
            continue;
        }
        let note = |what| Note {
            seq: r.seq,
            saved_at: r.saved_at,
            device: r.device,
            what,
        };
        match (&r.body, previous.get(&r.id).map(|p| &p.body)) {
            (Body::Deleted, _) => out.notes.push(note(NoteKind::Deleted)),
            (
                Body::Live {
                    name,
                    mtime_ns,
                    content,
                },
                Some(Body::Live {
                    name: old_name,
                    mtime_ns: old_mtime,
                    content: old_content,
                }),
            ) if content == old_content && mtime_ns == old_mtime => {
                let old_parent = previous[&r.id].parent;
                if name != old_name || r.parent != old_parent {
                    let to = tree.path(r.id).unwrap_or_else(|| vec![name.clone()]);
                    out.notes.push(note(NoteKind::Moved(to)));
                }
            }
            _ => {
                let number = out.versions.len() + 1;
                latest_version.insert(r.id, number);
                out.versions.push(Version {
                    number,
                    revision: r.clone(),
                });
            }
        }
        previous.insert(r.id, r.clone());
    }
    out.current = now_at.and_then(|id| latest_version.get(&id).copied());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tree::tests::{deleted, dir, file, id};

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn on(device: u8, mut r: Revision) -> Revision {
        r.device = Some(DeviceId::from_bytes([device; 16]));
        r
    }

    #[test]
    fn an_edited_file() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "docs"),
            on(1, file(2, 2, id(1), "report.pdf", 10)),
            on(2, file(3, 2, id(1), "report.pdf", 11)),
            on(2, file(4, 2, id(1), "report.pdf", 12)),
        ];
        let got = file_history(&h, &path(&["docs", "report.pdf"])).unwrap();
        assert_eq!(
            got.versions
                .iter()
                .map(|v| (
                    v.number,
                    v.revision.seq,
                    v.revision.device.unwrap().as_bytes()[0]
                ))
                .collect::<Vec<_>>(),
            vec![(1, 2, 1), (2, 3, 2), (3, 4, 2)]
        );
        assert_eq!(got.current, Some(3));
        assert!(got.notes.is_empty());
        assert_eq!(
            kind_at(&h, &path(&["docs", "report.pdf"])),
            Some(EntryKind::File)
        );
    }

    #[test]
    fn a_deleted_file() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "docs"),
            file(2, 2, id(1), "report.pdf", 10),
            file(3, 2, id(1), "report.pdf", 11),
            deleted(4, 2, id(1)),
        ];
        let got = file_history(&h, &path(&["docs", "report.pdf"])).unwrap();
        assert_eq!(got.versions.len(), 2);
        assert_eq!(got.current, None, "nothing is there now");
        assert_eq!(got.notes.len(), 1);
        assert_eq!(
            (got.notes[0].seq, &got.notes[0].what),
            (4, &NoteKind::Deleted)
        );
    }

    #[test]
    fn a_reused_name() {
        let h = vec![
            file(1, 1, EntryId::ROOT, "notes.txt", 1),
            file(2, 1, EntryId::ROOT, "notes.txt", 2),
            deleted(3, 1, EntryId::ROOT),
            file(4, 2, EntryId::ROOT, "notes.txt", 3),
        ];
        let got = file_history(&h, &path(&["Notes.TXT"])).unwrap();
        assert_eq!(
            got.versions
                .iter()
                .map(|v| (v.number, v.revision.id))
                .collect::<Vec<_>>(),
            vec![(1, id(1)), (2, id(1)), (3, id(2))]
        );
        assert_eq!(got.current, Some(3));
    }

    #[test]
    fn renamed_is_a_note_not_a_version() {
        let mut renamed = file(3, 2, EntryId::ROOT, "final.pdf", 10);
        // Same content and time as before: only the name changed.
        if let Body::Live { mtime_ns, .. } = &mut renamed.body {
            *mtime_ns = 2;
        }
        let h = vec![
            dir(1, 1, EntryId::ROOT, "docs"),
            file(2, 2, EntryId::ROOT, "draft.pdf", 10),
            renamed,
        ];
        let got = file_history(&h, &path(&["final.pdf"])).unwrap();
        assert_eq!(got.versions.len(), 1);
        assert_eq!(got.notes[0].what, NoteKind::Moved(path(&["final.pdf"])));
        assert_eq!(got.current, Some(1));
        // The old name has the same history: the same file was there.
        assert_eq!(
            file_history(&h, &path(&["draft.pdf"])).unwrap().current,
            None
        );
    }

    #[test]
    fn never_there() {
        let h = vec![dir(1, 1, EntryId::ROOT, "docs")];
        assert_eq!(file_history(&h, &path(&["nothing.txt"])), None);
        assert_eq!(kind_at(&h, &path(&["nothing.txt"])), None);
        assert_eq!(kind_at(&h, &path(&["docs"])), Some(EntryKind::Dir));
        assert_eq!(
            file_history(&h, &path(&["docs"])),
            None,
            "a folder has no versions"
        );
    }
}
