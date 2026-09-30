//! The account as it was at one point: which entries existed, where, and what they held.
//! Built from the history by applying revisions in order, so each entry has its latest
//! revision up to that point.

use std::collections::HashMap;

use klenba_core::EntryId;
use klenba_core::naming::normalize;

use super::model::{Body, Revision};

#[derive(Debug, Default)]
pub struct Tree {
    /// Each entry's latest revision, when it is live and readable.
    live: HashMap<EntryId, Revision>,
    /// Entries whose latest revision could not be read, with the folder they were in.
    unreadable: HashMap<EntryId, EntryId>,
    /// Live entries by parent and normalized name. The server keeps these unique.
    children: HashMap<(EntryId, String), EntryId>,
}

impl Tree {
    /// The state made of every revision up to and including sequence value `seq`.
    pub fn at_seq(history: &[Revision], seq: u64) -> Tree {
        Tree::build(history.iter().filter(|r| r.seq <= seq))
    }

    /// The state made of every revision saved strictly before `time` (Unix seconds).
    pub fn before(history: &[Revision], time: i64) -> Tree {
        Tree::build(history.iter().filter(|r| r.saved_at < time))
    }

    /// The state now, as far as the history goes.
    pub fn latest(history: &[Revision]) -> Tree {
        Tree::build(history.iter())
    }

    /// Applies revisions in sequence order.
    fn build<'a>(revisions: impl Iterator<Item = &'a Revision>) -> Tree {
        let mut tree = Tree::default();
        for r in revisions {
            tree.apply(r);
        }
        tree
    }

    /// Moves the tree forward by one revision, which must come after every revision
    /// already applied.
    pub fn apply(&mut self, r: &Revision) {
        if let Some(old) = self.live.remove(&r.id)
            && let Body::Live { name, .. } = &old.body
        {
            self.children.remove(&(old.parent, normalize(name)));
        }
        self.unreadable.remove(&r.id);
        match &r.body {
            Body::Live { name, .. } => {
                self.children.insert((r.parent, normalize(name)), r.id);
                self.live.insert(r.id, r.clone());
            }
            Body::Unreadable => {
                self.unreadable.insert(r.id, r.parent);
            }
            Body::Deleted => {}
        }
    }

    /// The entry's latest revision, if it is live and readable.
    pub fn get(&self, id: EntryId) -> Option<&Revision> {
        self.live.get(&id)
    }

    pub fn is_unreadable(&self, id: EntryId) -> bool {
        self.unreadable.contains_key(&id)
    }

    /// How many unreadable entries are in `folder` or a folder below it. Anything inside
    /// an unreadable folder is out of reach and not counted.
    pub fn unreadable_inside(&self, folder: EntryId) -> usize {
        self.unreadable
            .values()
            .filter(|&&parent| parent == folder || self.is_inside(parent, folder))
            .count()
    }

    /// The entry at `path` (names below the folder root), with names matched as the sync
    /// matches them: in normalized form. The empty path is the folder root.
    pub fn find(&self, path: &[String]) -> Option<EntryId> {
        let mut at = EntryId::ROOT;
        for name in path {
            at = *self.children.get(&(at, normalize(name)))?;
        }
        Some(at)
    }

    /// An entry's path below the folder root, if it and every folder above it are live and
    /// readable. The root's path is empty.
    pub fn path(&self, id: EntryId) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let mut at = id;
        while at != EntryId::ROOT {
            let r = self.live.get(&at)?;
            let Body::Live { name, .. } = &r.body else {
                return None;
            };
            names.push(name.clone());
            at = r.parent;
            if names.len() > self.live.len() {
                return None; // a cycle: not a path
            }
        }
        names.reverse();
        Some(names)
    }

    /// Every live, readable entry below `folder`, at any depth, with its path below the
    /// folder root, folders before their contents.
    pub fn below(&self, folder: EntryId) -> Vec<(Vec<String>, &Revision)> {
        let mut found: Vec<(Vec<String>, &Revision)> = self
            .live
            .values()
            .filter(|r| self.is_inside(r.id, folder))
            .filter_map(|r| Some((self.path(r.id)?, r)))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    /// Whether `id` is somewhere below `folder`.
    pub fn is_inside(&self, id: EntryId, folder: EntryId) -> bool {
        let mut at = id;
        for _ in 0..=self.live.len() {
            let Some(r) = self.live.get(&at) else {
                return false;
            };
            if r.parent == folder {
                return true;
            }
            at = r.parent;
        }
        false
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use klenba_core::metadata::EntryKind;

    use super::*;
    use crate::sync::model::Content;

    pub(crate) fn id(n: u8) -> EntryId {
        EntryId::from_bytes([n; 16])
    }

    pub(crate) fn dir(seq: u64, n: u8, parent: EntryId, name: &str) -> Revision {
        Revision {
            seq,
            id: id(n),
            rev: seq,
            parent,
            kind: EntryKind::Dir,
            saved_at: seq as i64 * 100,
            device: None,
            body: Body::Live {
                name: name.into(),
                mtime_ns: 0,
                content: None,
            },
        }
    }

    pub(crate) fn file(seq: u64, n: u8, parent: EntryId, name: &str, size: u64) -> Revision {
        Revision {
            kind: EntryKind::File,
            body: Body::Live {
                name: name.into(),
                mtime_ns: seq as i64,
                content: Some(Content {
                    size,
                    exec: false,
                    chunks: vec![],
                }),
            },
            ..dir(seq, n, parent, name)
        }
    }

    /// A file's deletion: the revision keeps the entry's kind.
    pub(crate) fn deleted(seq: u64, n: u8, parent: EntryId) -> Revision {
        Revision {
            kind: EntryKind::File,
            body: Body::Deleted,
            ..dir(seq, n, parent, "")
        }
    }

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn history() -> Vec<Revision> {
        vec![
            dir(1, 1, EntryId::ROOT, "Photos"),
            file(2, 2, id(1), "a.txt", 10),
            file(3, 2, id(1), "b.txt", 10),
            deleted(4, 2, id(1)),
        ]
    }

    #[test]
    fn the_state_at_each_point() {
        let h = history();
        let at2 = Tree::at_seq(&h, 2);
        assert_eq!(at2.find(&path(&["Photos", "a.txt"])), Some(id(2)));
        assert_eq!(at2.path(id(2)), Some(path(&["Photos", "a.txt"])));

        let at3 = Tree::at_seq(&h, 3);
        assert_eq!(at3.find(&path(&["Photos", "a.txt"])), None);
        assert_eq!(at3.find(&path(&["Photos", "b.txt"])), Some(id(2)));

        let at4 = Tree::at_seq(&h, 4);
        assert_eq!(at4.find(&path(&["Photos", "b.txt"])), None);
        assert_eq!(at4.get(id(2)), None);
        assert_eq!(at4.find(&path(&["Photos"])), Some(id(1)));
        assert_eq!(at4.find(&[]), Some(EntryId::ROOT));
    }

    #[test]
    fn strictly_before_a_time() {
        // Revision n was saved at n * 100 seconds.
        let h = history();
        let tree = Tree::before(&h, 300);
        assert_eq!(tree.find(&path(&["Photos", "a.txt"])), Some(id(2)));
        let tree = Tree::before(&h, 301);
        assert_eq!(tree.find(&path(&["Photos", "b.txt"])), Some(id(2)));
        assert!(Tree::before(&h, 100).find(&path(&["Photos"])).is_none());
    }

    #[test]
    fn names_match_as_the_sync_matches_them() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "Photos"),
            file(2, 2, id(1), "Caf\u{e9}.txt", 1),
        ];
        let tree = Tree::latest(&h);
        assert_eq!(tree.find(&path(&["photos", "CAF\u{c9}.TXT"])), Some(id(2)));
        // Decomposed: "e" followed by a combining acute accent.
        assert_eq!(
            tree.find(&path(&["Photos", "Cafe\u{301}.txt"])),
            Some(id(2))
        );
        assert_eq!(tree.path(id(2)), Some(path(&["Photos", "Caf\u{e9}.txt"])));
    }

    #[test]
    fn unreadable_entries_have_no_path() {
        let mut h = history();
        h.truncate(2);
        h.push(Revision {
            body: Body::Unreadable,
            ..dir(3, 1, EntryId::ROOT, "Photos")
        });
        let tree = Tree::latest(&h);
        assert!(tree.is_unreadable(id(1)));
        assert_eq!(tree.find(&path(&["Photos"])), None);
        assert_eq!(tree.path(id(2)), None, "its folder cannot be read");
    }

    #[test]
    fn everything_below_a_folder() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "Photos"),
            dir(2, 2, id(1), "2024"),
            file(3, 3, id(2), "x.jpg", 1),
            file(4, 4, id(1), "y.jpg", 1),
            file(5, 5, EntryId::ROOT, "outside.txt", 1),
        ];
        let tree = Tree::latest(&h);
        let below: Vec<Vec<String>> = tree.below(id(1)).into_iter().map(|(p, _)| p).collect();
        assert_eq!(
            below,
            vec![
                path(&["Photos", "2024"]),
                path(&["Photos", "2024", "x.jpg"]),
                path(&["Photos", "y.jpg"])
            ]
        );
        assert_eq!(tree.below(EntryId::ROOT).len(), 5);
    }
}
