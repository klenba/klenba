//! Planning a restore: from the history and a target, the steps that put a path back as
//! it was. Pure, like the sync planner: every decision is made here, over plain data.
//!
//! A restore works by path and never deletes, moves or renames anything:
//!
//! ```text
//!   the path now               then              step
//!   a file, other content      a file            put the old content back in place
//!   a file, the same content   a file            nothing
//!   nothing                    a file or folder  bring it back, parent folders first
//!   a folder                   a folder          nothing; its contents path by path
//!   a folder / a file          a file / folder   left alone and reported
//! ```

use std::collections::HashMap;

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::naming::normalize;

use super::model::{Body, Revision};
use super::tree::Tree;
use super::versions::{file_history, kind_at};
use crate::error::{Error, Result};
use crate::sync::model::Content;

/// What to restore a path to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A file's version, by its number in `klenba history`.
    Version(usize),
    /// The path as it was just before this time, in Unix seconds.
    Before(i64),
    /// The last version of a file where nothing is now.
    Last,
}

/// An entry as it is restored: its name and, for a file, its content, as they were then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub kind: EntryKind,
    pub name: String,
    pub mtime_ns: i64,
    pub content: Option<Content>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Puts old content back into the file at `path` now: entry `id`, at `base_rev`.
    PutBack {
        path: Vec<String>,
        id: EntryId,
        base_rev: u64,
        restored: Restored,
    },
    /// Brings an entry back at `path`, as the new entry `id` in the folder `parent`.
    BringBack {
        path: Vec<String>,
        id: EntryId,
        parent: EntryId,
        restored: Restored,
    },
}

/// Why a path cannot be restored.
pub const FILE_WHERE_FOLDER: &str = "a folder is there now, and a file was then";
pub const FOLDER_WHERE_FILE: &str = "a file is there now, and a folder was then";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files brought back where nothing is now.
    pub brought_back: Vec<Vec<String>>,
    /// Files put back to their earlier content.
    pub put_back: Vec<Vec<String>>,
    /// Folders brought back.
    pub folders: Vec<Vec<String>>,
    /// Files there now that were not there then: left as they are.
    pub left_alone: usize,
    /// Paths that cannot be restored, each with why. Nothing below them is restored.
    pub cannot: Vec<(Vec<String>, &'static str)>,
    /// Items that could not be read: left as they are.
    pub unreadable: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// In order: every folder before its contents.
    pub steps: Vec<Step>,
    pub summary: Summary,
}

/// How a path reads in messages.
pub fn shown(path: &[String]) -> String {
    if path.is_empty() {
        "your klenba folder".into()
    } else {
        path.join("/")
    }
}

/// Plans restoring `path` (names below the folder root) to `target`, from the whole
/// history. `now_ns` dates any parent folder the history has no record of.
pub fn plan(history: &[Revision], path: &[String], target: Target, now_ns: i64) -> Result<Plan> {
    let now = Tree::latest(history);
    let mut planner = Planner {
        now: &now,
        cursor: history.last().map_or(0, |r| r.seq),
        now_ns,
        made: HashMap::new(),
        blocked: Vec::new(),
        plan: Plan::default(),
    };
    let listing = || format!("`klenba history {}` lists them", shown(path));
    match target {
        Target::Before(time) => {
            let then = Tree::before(history, time);
            let Some(at) = then.find(path) else {
                return Err(Error::usage(format!(
                    "nothing was at {} at that time",
                    shown(path)
                )));
            };
            match then.get(at) {
                Some(r) if r.kind == EntryKind::File => planner.file(path, r, &then),
                _ => planner.folder(path, at, &then),
            }
        }
        Target::Version(_) | Target::Last => {
            match kind_at(history, path) {
                None => {
                    return Err(Error::usage(format!(
                        "nothing has ever been at {}",
                        shown(path)
                    )));
                }
                Some(EntryKind::Dir) => {
                    return Err(Error::usage(format!(
                        "{} is a folder: restore it as it was at a time, with --at; `klenba \
                         history {}` shows when it changed",
                        shown(path),
                        shown(path)
                    )));
                }
                Some(EntryKind::File) => {}
            }
            let versions = file_history(history, path)
                .expect("a file was there")
                .versions;
            let version = match target {
                Target::Version(n) => versions.get(n.wrapping_sub(1)).ok_or_else(|| {
                    Error::usage(format!("{} has no version {n}; {}", shown(path), listing()))
                })?,
                _ => {
                    if now.find(path).is_some() {
                        return Err(Error::usage(format!(
                            "{} is there now: say which version to put back, with --version \
                             or --at; {}",
                            shown(path),
                            listing()
                        )));
                    }
                    versions.last().expect("at least one version")
                }
            };
            if version.revision.body == Body::Unreadable {
                return Err(Error::usage(format!(
                    "version {} of {} could not be read, so it cannot be restored",
                    version.number,
                    shown(path)
                )));
            }
            let then = Tree::at_seq(history, version.revision.seq);
            planner.file(path, &version.revision, &then);
        }
    }
    Ok(planner.plan)
}

/// What is at a path now, as far as the plan is concerned.
enum Now<'a> {
    Nothing,
    /// The root, or a folder the plan brings back.
    Folder(EntryId),
    Entry(&'a Revision),
}

struct Planner<'a> {
    now: &'a Tree,
    cursor: u64,
    now_ns: i64,
    /// Folders the plan brings back, by normalized path.
    made: HashMap<Vec<String>, EntryId>,
    /// Normalized paths that cannot be restored: nothing below them is.
    blocked: Vec<Vec<String>>,
    plan: Plan,
}

fn key(path: &[String]) -> Vec<String> {
    path.iter().map(|n| normalize(n)).collect()
}

/// The old name, when it is the name at the path in another case or Unicode form; the
/// name at the path otherwise (the file was renamed since), since the name must match
/// the path the server files it under.
fn name_for(old: &str, at_path: &str) -> String {
    if normalize(old) == normalize(at_path) {
        old.to_owned()
    } else {
        at_path.to_owned()
    }
}

/// An ID for an entry the restore brings back: derived from what it restores and where
/// the history stood, so a batch retried after a lost response is recognized, while a
/// later restore of the same thing gets a new ID.
fn restored_id(from: EntryId, rev: u64, name: &str, cursor: u64) -> EntryId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"klenba restored entry id v1\0");
    hasher.update(from.as_bytes());
    hasher.update(&rev.to_le_bytes());
    hasher.update(normalize(name).as_bytes());
    hasher.update(&cursor.to_le_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    EntryId::from_bytes(bytes)
}

impl<'a> Planner<'a> {
    fn now_at(&self, path: &[String]) -> Now<'a> {
        match self.now.find(path) {
            Some(EntryId::ROOT) => Now::Folder(EntryId::ROOT),
            Some(id) => Now::Entry(self.now.get(id).expect("found entries are live")),
            None => match self.made.get(&key(path)) {
                Some(id) => Now::Folder(*id),
                None => Now::Nothing,
            },
        }
    }

    fn is_blocked(&self, path: &[String]) -> bool {
        let k = key(path);
        self.blocked.iter().any(|b| k.starts_with(b))
    }

    fn cannot(&mut self, path: &[String], why: &'static str) {
        self.blocked.push(key(path));
        self.plan.summary.cannot.push((path.to_vec(), why));
    }

    /// The folder at `path` now or brought back, bringing it back if needed. None when a
    /// file is in the way, which is reported.
    fn folder_at(&mut self, path: &[String], then: &Tree) -> Option<EntryId> {
        match self.now_at(path) {
            Now::Folder(id) => return Some(id),
            Now::Entry(r) if r.kind == EntryKind::Dir => return Some(r.id),
            Now::Entry(_) => {
                self.cannot(path, FOLDER_WHERE_FILE);
                return None;
            }
            Now::Nothing => {}
        }
        let parent = self.folder_at(&path[..path.len() - 1], then)?;
        let name = path.last().expect("not the root");
        let old = then
            .find(path)
            .and_then(|id| then.get(id))
            .filter(|r| r.kind == EntryKind::Dir);
        let (id, restored) = match old {
            Some(r) => {
                let Body::Live {
                    name: old_name,
                    mtime_ns,
                    ..
                } = &r.body
                else {
                    unreachable!("the tree holds live revisions")
                };
                (
                    restored_id(r.id, r.rev, "", self.cursor),
                    Restored {
                        kind: EntryKind::Dir,
                        name: name_for(old_name, name),
                        mtime_ns: *mtime_ns,
                        content: None,
                    },
                )
            }
            None => (
                restored_id(parent, 0, name, self.cursor),
                Restored {
                    kind: EntryKind::Dir,
                    name: name.clone(),
                    mtime_ns: self.now_ns,
                    content: None,
                },
            ),
        };
        self.plan.steps.push(Step::BringBack {
            path: path.to_vec(),
            id,
            parent,
            restored,
        });
        self.plan.summary.folders.push(path.to_vec());
        self.made.insert(key(path), id);
        Some(id)
    }

    /// Restores one file at `path` to the live revision `from`.
    fn file(&mut self, path: &[String], from: &Revision, then: &Tree) {
        if self.is_blocked(path) {
            return;
        }
        let Body::Live {
            name: old_name,
            mtime_ns,
            content,
        } = &from.body
        else {
            return;
        };
        let at_path = path.last().expect("a file is not the root");
        match self.now_at(path) {
            Now::Entry(now) if now.kind == EntryKind::File => {
                let Body::Live {
                    name: now_name,
                    mtime_ns: now_mtime,
                    content: now_content,
                } = &now.body
                else {
                    unreachable!("the tree holds live revisions")
                };
                if now_content == content && now_mtime == mtime_ns {
                    return;
                }
                self.plan.steps.push(Step::PutBack {
                    path: path.to_vec(),
                    id: now.id,
                    base_rev: now.rev,
                    restored: Restored {
                        kind: EntryKind::File,
                        name: name_for(old_name, now_name),
                        mtime_ns: *mtime_ns,
                        content: content.clone(),
                    },
                });
                self.plan.summary.put_back.push(path.to_vec());
            }
            Now::Entry(_) | Now::Folder(_) => self.cannot(path, FILE_WHERE_FOLDER),
            Now::Nothing => {
                let Some(parent) = self.folder_at(&path[..path.len() - 1], then) else {
                    return;
                };
                self.plan.steps.push(Step::BringBack {
                    path: path.to_vec(),
                    id: restored_id(from.id, from.rev, "", self.cursor),
                    parent,
                    restored: Restored {
                        kind: EntryKind::File,
                        name: name_for(old_name, at_path),
                        mtime_ns: *mtime_ns,
                        content: content.clone(),
                    },
                });
                self.plan.summary.brought_back.push(path.to_vec());
            }
        }
    }

    /// Restores the folder at `path`, which is `at` in `then`, with everything in it.
    fn folder(&mut self, path: &[String], at: EntryId, then: &Tree) {
        if !path.is_empty() && self.folder_at(path, then).is_none() {
            return;
        }
        for (inside, r) in then.below(at) {
            if self.is_blocked(&inside) {
                continue;
            }
            match r.kind {
                EntryKind::Dir => {
                    self.folder_at(&inside, then);
                }
                EntryKind::File => self.file(&inside, r, then),
            }
        }
        self.plan.summary.unreadable += then.unreadable_inside(at);
        if let Some(now_at) = self.now.find(path) {
            self.plan.summary.left_alone += self
                .now
                .below(now_at)
                .iter()
                .filter(|(p, r)| r.kind == EntryKind::File && then.find(p).is_none())
                .count();
        }
    }
}

#[cfg(test)]
mod tests;
