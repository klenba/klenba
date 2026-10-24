//! Which revisions can affect an answer, so that looking at one folder or file does not
//! replay the whole history.
//!
//! The lookups in this module's neighbours (`browse::items`, `versions::file_history`,
//! `timeline::timeline`) replay every revision. On a large history that takes a second. The
//! index answers a different question: which revisions can change *this* answer? Those
//! revisions, in their original order, go to the same functions, which give the same answer
//! over them as over everything, because nothing left out could have changed it. The tests
//! compare the two on generated histories.
//!
//! ```text
//! path -> entries that ever held a name on the way to it
//!      -> (listing) the entries ever directly in the folder
//!      -> (changes) every entry ever below it
//!      -> their parents, up to the top
//!      -> all revisions of those entries, in order
//! ```
//!
//! An entry that never held a name on the way to a path cannot change which entry `find`
//! returns for it, and one that was never below a folder cannot change what happened in it.
//! An answer can still be large: a folder with a hundred thousand files below it has that
//! many revisions in its changes.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::naming::normalize;
use klenba_protocol::DeviceId;

use super::browse::{self, Item};
use super::model::{Body, Revision};
use super::show::{Entries, entries};
use super::versions::kind_at;
use crate::error::Result;

#[derive(Debug, Clone, Default)]
pub struct HistoryIndex {
    /// Where each entry's revisions are in the history, in order.
    by_entry: HashMap<EntryId, Vec<u32>>,
    /// Where the revisions saved with a folder as their parent are. A deletion has the folder
    /// the entry was in.
    by_parent: HashMap<EntryId, Vec<u32>>,
    /// Every entry that ever held a name in a folder, by the name as the sync matches it.
    slots: HashMap<(EntryId, String), Vec<EntryId>>,
}

impl HistoryIndex {
    /// One pass over the history, which must be in sequence order.
    pub fn build(history: &[Revision]) -> HistoryIndex {
        let mut index = HistoryIndex::default();
        for (at, r) in history.iter().enumerate() {
            let at = u32::try_from(at).expect("fewer than 2^32 revisions");
            index.by_entry.entry(r.id).or_default().push(at);
            index.by_parent.entry(r.parent).or_default().push(at);
            if let Body::Live { name, .. } = &r.body {
                let holders = index.slots.entry((r.parent, normalize(name))).or_default();
                if !holders.contains(&r.id) {
                    holders.push(r.id);
                }
            }
        }
        index
    }

    /// What `browse::items` gives for the folder at `path` over the whole history.
    pub fn items(&self, history: &[Revision], path: &[String]) -> Vec<Item> {
        browse::items(&self.listing(history, path), path)
    }

    /// What `show::entries` gives for `path` over the whole history: a file's versions, or
    /// a folder's changes.
    pub fn entries(
        &self,
        history: &[Revision],
        path: &[String],
        names: &HashMap<DeviceId, String>,
        time: &dyn Fn(i64) -> String,
    ) -> Result<Entries> {
        let file = self.file(history, path);
        let seen = match kind_at(&file, path) {
            Some(EntryKind::Dir) => self.changes(history, path),
            _ => file,
        };
        entries(&seen, path, names, time)
    }

    /// The revisions that decide what is at `path` and what happened to it, for
    /// `kind_at` and `file_history`.
    pub fn file(&self, history: &[Revision], path: &[String]) -> Vec<Revision> {
        let (held, _) = self.chain(path);
        self.gather(history, held)
    }

    /// The revisions that decide the names ever directly in the folder at `path`, for
    /// `browse::items`.
    pub fn listing(&self, history: &[Revision], path: &[String]) -> Vec<Revision> {
        let (mut wanted, folders) = self.chain(path);
        for folder in &folders {
            for &at in self.by_parent.get(folder).into_iter().flatten() {
                wanted.insert(history[at as usize].id);
            }
        }
        self.gather(history, wanted)
    }

    /// The revisions that decide what happened inside the folder at `path`, at any depth,
    /// for `timeline`.
    pub fn changes(&self, history: &[Revision], path: &[String]) -> Vec<Revision> {
        let (mut wanted, folders) = self.chain(path);
        // Entries on the way to the path can also be below it, so what has been searched is
        // not the same as what is wanted.
        let mut searched: HashSet<EntryId> = folders.iter().copied().collect();
        let mut work: Vec<EntryId> = folders;
        wanted.extend(work.iter().copied().filter(|&f| f != EntryId::ROOT));
        while let Some(folder) = work.pop() {
            for &at in self.by_parent.get(&folder).into_iter().flatten() {
                let below = history[at as usize].id;
                wanted.insert(below);
                if searched.insert(below) {
                    work.push(below);
                }
            }
        }
        self.gather(history, wanted)
    }

    /// Every entry that ever held a name on the way to `path`, and those that ever held the
    /// last one (the root for the empty path), whenever it was.
    fn chain(&self, path: &[String]) -> (HashSet<EntryId>, Vec<EntryId>) {
        let mut held = HashSet::new();
        let mut level = vec![EntryId::ROOT];
        for name in path {
            let name = normalize(name);
            // An entry can hold a name at two levels of one path, when it was moved from
            // one to the other, so each level counts its own.
            let mut next: Vec<EntryId> = Vec::new();
            for folder in &level {
                for holder in self
                    .slots
                    .get(&(*folder, name.clone()))
                    .into_iter()
                    .flatten()
                {
                    held.insert(*holder);
                    if !next.contains(holder) {
                        next.push(*holder);
                    }
                }
            }
            level = next;
            if level.is_empty() {
                break;
            }
        }
        (held, level)
    }

    /// Every revision of `wanted` and of the folders above them, in history order.
    fn gather(&self, history: &[Revision], mut wanted: HashSet<EntryId>) -> Vec<Revision> {
        // Where a move went is named from the folders above it.
        let mut work: Vec<EntryId> = wanted.iter().copied().collect();
        while let Some(entry) = work.pop() {
            for &at in self.by_entry.get(&entry).into_iter().flatten() {
                let parent = history[at as usize].parent;
                if parent != EntryId::ROOT && wanted.insert(parent) {
                    work.push(parent);
                }
            }
        }
        let mut at: Vec<u32> = wanted
            .iter()
            .flat_map(|e| self.by_entry.get(e).into_iter().flatten().copied())
            .collect();
        at.sort_unstable();
        at.into_iter()
            .map(|at| history[at as usize].clone())
            .collect()
    }
}
