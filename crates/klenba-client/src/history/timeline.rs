//! What happened inside a folder, for `klenba history <folder>`: every change to
//! something that was inside it at the time, grouped by computer and minute.

use std::collections::HashMap;

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_protocol::DeviceId;

use super::model::{Body, Revision};
use super::tree::Tree;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub added: usize,
    pub changed: usize,
    pub deleted: usize,
    /// Renamed, moved within, moved in or moved out.
    pub moved: usize,
}

impl Counts {
    pub fn is_empty(&self) -> bool {
        *self == Counts::default()
    }
}

/// The changes one computer made inside the folder in one minute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    /// The start of the minute, in Unix seconds.
    pub minute: i64,
    pub device: Option<DeviceId>,
    pub files: Counts,
    pub folders: Counts,
    /// The last sequence value in it.
    pub last_seq: u64,
}

enum Change {
    Added,
    Changed,
    Deleted,
    Moved,
}

fn inside(tree: &Tree, id: EntryId, folder: &[String]) -> bool {
    tree.get(id).is_some() && tree.find(folder).is_some_and(|f| tree.is_inside(id, f))
}

/// The folder's changes, newest first.
pub fn timeline(history: &[Revision], folder: &[String]) -> Vec<Moment> {
    let mut tree = Tree::default();
    let mut moments: Vec<Moment> = Vec::new();
    let mut index: HashMap<(i64, Option<DeviceId>), usize> = HashMap::new();
    for r in history {
        let before = tree.get(r.id).cloned();
        let was = inside(&tree, r.id, folder);
        tree.apply(r);
        let is = inside(&tree, r.id, folder);
        let change = match (was, is) {
            (false, false) => continue,
            (false, true) if before.is_some() => Change::Moved,
            (false, true) => Change::Added,
            (true, false) if r.body == Body::Deleted => Change::Deleted,
            (true, false) => Change::Moved,
            (true, true) => {
                let before = before.expect("was inside");
                let name = |r: &Revision| match &r.body {
                    Body::Live { name, .. } => Some(name.clone()),
                    _ => None,
                };
                if before.parent != r.parent || name(&before) != name(r) {
                    Change::Moved
                } else {
                    Change::Changed
                }
            }
        };
        let minute = r.saved_at.div_euclid(60) * 60;
        let at = *index.entry((minute, r.device)).or_insert_with(|| {
            moments.push(Moment {
                minute,
                device: r.device,
                files: Counts::default(),
                folders: Counts::default(),
                last_seq: r.seq,
            });
            moments.len() - 1
        });
        let moment = &mut moments[at];
        moment.last_seq = r.seq;
        let counts = match r.kind {
            EntryKind::File => &mut moment.files,
            EntryKind::Dir => &mut moment.folders,
        };
        match change {
            Change::Added => counts.added += 1,
            Change::Changed => counts.changed += 1,
            Change::Deleted => counts.deleted += 1,
            Change::Moved => counts.moved += 1,
        }
    }
    moments.sort_by_key(|m| std::cmp::Reverse(m.last_seq));
    moments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tree::tests::{deleted, dir, file, id};

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// Saved at `second`, by `device`.
    fn at(second: i64, device: u8, mut r: Revision) -> Revision {
        r.saved_at = second;
        r.device = Some(DeviceId::from_bytes([device; 16]));
        r
    }

    #[test]
    fn a_mass_deletion_is_one_line() {
        let mut h = vec![at(0, 1, dir(1, 1, EntryId::ROOT, "Photos"))];
        let mut seq = 2;
        let ids: Vec<EntryId> = (0..212u16)
            .map(|i| {
                let mut bytes = [9u8; 16];
                bytes[..2].copy_from_slice(&i.to_be_bytes());
                EntryId::from_bytes(bytes)
            })
            .collect();
        for (i, entry) in ids.iter().enumerate() {
            let mut r = file(seq, 0, id(1), &format!("p{i}.jpg"), 1);
            r.id = *entry;
            h.push(at(10, 1, r));
            seq += 1;
        }
        for entry in &ids {
            let mut r = deleted(seq, 0, id(1));
            r.id = *entry;
            // Spread over the seconds of one minute, 4980 to 5039.
            h.push(at(4980 + (seq as i64 % 60), 2, r));
            seq += 1;
        }
        let lines = timeline(&h, &path(&["Photos"]));
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].minute, lines[0].files.deleted), (4980, 212));
        assert_eq!(lines[0].device, Some(DeviceId::from_bytes([2; 16])));
        assert_eq!(lines[1].files.added, 212);
        // The root sees the folder itself added too.
        let root = timeline(&h, &[]);
        assert_eq!((root[1].files.added, root[1].folders.added), (212, 1));
    }

    #[test]
    fn changed_moved_in_and_out() {
        let h = vec![
            at(0, 1, dir(1, 1, EntryId::ROOT, "Photos")),
            at(0, 1, file(2, 2, EntryId::ROOT, "loose.jpg", 1)),
            at(0, 1, file(3, 3, id(1), "kept.jpg", 1)),
            at(100, 1, file(4, 3, id(1), "kept.jpg", 2)),
            at(200, 1, file(5, 2, id(1), "loose.jpg", 1)),
            at(300, 1, file(6, 3, EntryId::ROOT, "kept.jpg", 2)),
            at(400, 1, file(7, 2, id(1), "renamed.jpg", 1)),
        ];
        let lines = timeline(&h, &path(&["photos"]));
        let files: Vec<Counts> = lines.iter().map(|m| m.files).collect();
        let c = |added, changed, deleted, moved| Counts {
            added,
            changed,
            deleted,
            moved,
        };
        assert_eq!(
            files,
            vec![
                c(0, 0, 0, 1), // renamed inside
                c(0, 0, 0, 1), // moved out
                c(0, 0, 0, 1), // moved in
                c(0, 1, 0, 0), // edited
                c(1, 0, 0, 0), // kept.jpg added; loose.jpg was outside
            ]
        );
    }

    #[test]
    fn two_computers_in_one_minute_are_two_lines() {
        let h = vec![
            at(0, 1, dir(1, 1, EntryId::ROOT, "docs")),
            at(60, 1, file(2, 2, id(1), "a.txt", 1)),
            at(61, 2, file(3, 3, id(1), "b.txt", 1)),
            at(62, 1, file(4, 4, id(1), "c.txt", 1)),
        ];
        let lines = timeline(&h, &path(&["docs"]));
        assert_eq!(
            lines
                .iter()
                .map(|m| (m.device.unwrap().as_bytes()[0], m.files.added))
                .collect::<Vec<_>>(),
            vec![(1, 2), (2, 1)]
        );
    }
}
