//! What was ever directly inside a folder, for browsing: the names `klenba history` can be
//! asked about, live or deleted.

use std::collections::{HashMap, HashSet};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::naming::normalize;

use super::model::{Body, Revision};
use super::tree::Tree;

/// A name that was ever directly inside a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The name as it was last written there.
    pub name: String,
    pub kind: EntryKind,
    /// Nothing is at this name now: it was deleted, renamed or moved away, or the folder it
    /// was in is gone.
    pub deleted: bool,
    /// The sequence value of the last change to this name in the folder.
    pub last_seq: u64,
}

/// The names that were ever directly inside the folder at `path`, folders first, then by
/// name. Names are matched as the sync matches them, so `Notes.txt` and `notes.txt` are one
/// item, shown with the name last written. The folder at `path` may be gone, and a folder
/// that was at the path before a different one was there counts too.
pub fn items(history: &[Revision], path: &[String]) -> Vec<Item> {
    // Every folder that was ever at the path.
    let mut tree = Tree::default();
    let mut folders: HashSet<EntryId> = HashSet::new();
    if path.is_empty() {
        folders.insert(EntryId::ROOT);
    }
    for r in history {
        tree.apply(r);
        if let Some(at) = tree.find(path).and_then(|id| tree.get(id))
            && at.kind == EntryKind::Dir
        {
            folders.insert(at.id);
        }
    }
    let folder_is_live = path.is_empty() || tree.find(path).is_some();

    let mut found: HashMap<String, Item> = HashMap::new();
    // Which name in the folder each entry holds now, and how many entries hold each name.
    let mut holds: HashMap<EntryId, String> = HashMap::new();
    let mut held: HashMap<String, usize> = HashMap::new();
    for r in history {
        let was = holds.remove(&r.id);
        if let Some(old) = &was {
            *held.get_mut(old).expect("a held name is counted") -= 1;
        }
        if let Body::Live { name, .. } = &r.body
            && folders.contains(&r.parent)
        {
            let key = normalize(name);
            holds.insert(r.id, key.clone());
            *held.entry(key.clone()).or_default() += 1;
            found.insert(
                key,
                Item {
                    name: name.clone(),
                    kind: r.kind,
                    deleted: false,
                    last_seq: r.seq,
                },
            );
        }
        // Left its old name: deleted, renamed or moved away. Unless another entry has
        // taken that name since, the name is now empty.
        if let Some(old) = was
            && held[&old] == 0
            && let Some(item) = found.get_mut(&old)
        {
            item.deleted = true;
            item.last_seq = r.seq;
        }
    }
    let mut items: Vec<Item> = found
        .into_values()
        .map(|mut item| {
            item.deleted |= !folder_is_live;
            item
        })
        .collect();
    items.sort_by(|a, b| {
        (a.kind != EntryKind::Dir, normalize(&a.name))
            .cmp(&(b.kind != EntryKind::Dir, normalize(&b.name)))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tree::tests::{deleted, dir, file, id};

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn names(items: &[Item]) -> Vec<(String, bool)> {
        items.iter().map(|i| (i.name.clone(), i.deleted)).collect()
    }

    #[test]
    fn live_and_deleted_files_with_folders_first() {
        let h = vec![
            file(1, 1, EntryId::ROOT, "b.txt", 1),
            file(2, 2, EntryId::ROOT, "a.txt", 1),
            dir(3, 3, EntryId::ROOT, "Photos"),
            deleted(4, 2, EntryId::ROOT),
        ];
        let got = items(&h, &[]);
        assert_eq!(
            names(&got),
            vec![
                ("Photos".into(), false),
                ("a.txt".into(), true),
                ("b.txt".into(), false)
            ]
        );
        assert_eq!(got[1].last_seq, 4);
    }

    #[test]
    fn a_reused_name_is_one_live_item() {
        let h = vec![
            file(1, 1, EntryId::ROOT, "notes.txt", 1),
            deleted(2, 1, EntryId::ROOT),
            file(3, 2, EntryId::ROOT, "notes.txt", 2),
        ];
        assert_eq!(names(&items(&h, &[])), vec![("notes.txt".into(), false)]);
    }

    #[test]
    fn a_renamed_file_leaves_its_old_name_deleted() {
        let h = vec![
            file(1, 1, EntryId::ROOT, "draft.pdf", 1),
            file(2, 1, EntryId::ROOT, "final.pdf", 1),
        ];
        assert_eq!(
            names(&items(&h, &[])),
            vec![("draft.pdf".into(), true), ("final.pdf".into(), false)]
        );
    }

    #[test]
    fn a_file_moved_into_another_folder_is_deleted_here() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "a"),
            dir(2, 2, EntryId::ROOT, "b"),
            file(3, 3, id(1), "x.txt", 1),
            file(4, 3, id(2), "x.txt", 1),
        ];
        assert_eq!(
            names(&items(&h, &path(&["a"]))),
            vec![("x.txt".into(), true)]
        );
        assert_eq!(
            names(&items(&h, &path(&["b"]))),
            vec![("x.txt".into(), false)]
        );
    }

    #[test]
    fn case_and_unicode_forms_are_one_name() {
        let h = vec![
            file(1, 1, EntryId::ROOT, "Notes.txt", 1),
            file(2, 1, EntryId::ROOT, "notes.txt", 1),
            file(3, 2, EntryId::ROOT, "caf\u{e9}.txt", 1),
            file(4, 3, EntryId::ROOT, "cafe\u{301}.txt", 1),
        ];
        let got = items(&h, &[]);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[1].name, "notes.txt");
    }

    #[test]
    fn a_deleted_folder_can_still_be_opened() {
        let h = vec![
            dir(1, 1, EntryId::ROOT, "docs"),
            file(2, 2, id(1), "report.pdf", 1),
            Revision {
                kind: EntryKind::Dir,
                ..deleted(3, 1, EntryId::ROOT)
            },
        ];
        assert_eq!(names(&items(&h, &[])), vec![("docs".into(), true)]);
        assert_eq!(
            names(&items(&h, &path(&["docs"]))),
            vec![("report.pdf".into(), true)]
        );
    }

    #[test]
    fn nothing_there_is_empty() {
        assert!(items(&[], &[]).is_empty());
        assert!(items(&[dir(1, 1, EntryId::ROOT, "a")], &path(&["b"])).is_empty());
    }
}
