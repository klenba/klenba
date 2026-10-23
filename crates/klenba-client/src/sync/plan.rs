//! The planner. Pure: plain data in, plain data out, no disk, no server.
//!
//! 1. **Match** what is on disk to the synced tree: by normalized path, then by inode
//!    (a local rename or move). Everything else on disk is new.
//! 2. **Merge** each entry's synced, local and remote states into one target state: the
//!    state both sides should end in. A conflict never loses a version: the version that
//!    loses the name becomes a conflicted copy, an entry of its own.
//! 3. **Order** the steps that take the disk and the server to the target, each in an
//!    order its side accepts at every step.
//!
//! Entries that need a new ID during the merge (a conflicted copy, an edited entry the
//! server deleted) get one derived from what they came from. A run that stops after
//! committing them finds them on the server next time and adopts them instead of making
//! them again.

use std::collections::{BTreeMap, HashMap, HashSet};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::naming::{MAX_NAME_BYTES, normalize};
use unicode_normalization::UnicodeNormalization;

use crate::error::Error;

use super::model::{
    Content, Fingerprint, Node, RemoteNode, RemoteTree, SyncedNode, SyncedTree, path_of,
};
use super::scan::{LocalItem, SkipReason, Skipped, WORK_DIR};

// ---- Matching -------------------------------------------------------------------------------

/// An entry as found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalView {
    /// Its position (name as spelled on disk) and content. A file whose content is not
    /// known (it was busy) has `None`: it is taken as unchanged, or left out if new.
    pub node: Node,
    pub fingerprint: Fingerprint,
    /// Matched to its synced entry by path alone: another inode is at that path now.
    pub by_path_only: bool,
}

pub type LocalTree = HashMap<EntryId, LocalView>;

/// What matching produced: the local tree, and the files that must be read to know their
/// content because they are new or changed since the last sync.
#[derive(Debug, Clone, Default)]
pub struct Matched {
    pub local: LocalTree,
    /// With each file's path below the folder.
    pub needs_content: Vec<(EntryId, Vec<String>)>,
}

fn normalized(path: &[String]) -> Vec<String> {
    path.iter().map(|p| normalize(p)).collect()
}

/// Whether two paths are spelled the same, up to Unicode normalization form.
fn same_spelling(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y || x.nfc().eq(y.nfc()))
}

fn synced_path(synced: &SyncedTree, id: EntryId) -> Option<Vec<String>> {
    path_of(id, |e| {
        synced.get(&e).map(|s| (s.node.parent, s.node.name.clone()))
    })
}

/// Step 1: which synced entry each item on disk is, or a new ID for it. `items` lists
/// every folder before its contents, as the scanner does.
pub fn match_local(
    items: &[LocalItem],
    synced: &SyncedTree,
    new_id: &mut dyn FnMut() -> EntryId,
) -> Matched {
    let mut by_path: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        by_path.entry(normalized(&item.path)).or_default().push(i);
    }
    let mut assigned: Vec<Option<EntryId>> = vec![None; items.len()];

    // Four passes, strongest evidence first:
    //  1. same path and same inode;
    //  2. same inode and unchanged (a file with the same size and mtime, or a folder):
    //     moved, even if something new now has its old path;
    //  3. same inode: moved and changed, if nothing of its kind spelled the same is at
    //     its old path now, other than items already matched to other entries;
    //  4. same path, spelled the same.
    // Paths compare in normalized form. After an interrupted run two synced entries can
    // briefly share a path; the inode tells them apart.
    let mut entries: Vec<(EntryId, Vec<String>)> = synced
        .keys()
        .filter_map(|id| synced_path(synced, *id).map(|p| (*id, p)))
        .collect();
    entries.sort();
    // Each entry's path in normalized form, once, rather than in every pass.
    let normalized_paths: HashMap<EntryId, Vec<String>> = entries
        .iter()
        .map(|(id, path)| (*id, normalized(path)))
        .collect();
    let mut by_inode: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        by_inode.entry(item.fingerprint.inode).or_default().push(i);
    }
    let mut matched: HashSet<EntryId> = HashSet::new();
    let mut by_path_only: HashSet<EntryId> = HashSet::new();
    // First of all, a file a stopped run downloaded for an entry just before stopping.
    for (id, _) in &entries {
        let s = &synced[id];
        let Some(inode) = s.pending_inode else {
            continue;
        };
        let free = by_inode.get(&inode).and_then(|c| {
            c.iter()
                .copied()
                .find(|&i| assigned[i].is_none() && items[i].kind == s.node.kind)
        });
        if let Some(i) = free {
            assigned[i] = Some(*id);
            matched.insert(*id);
        }
    }
    // Pass 3 repeats: an old path holding an item already known to be another entry's
    // counts as empty.
    let passes = [1, 2, 3, 3, 3, 3, 4];
    for pass in passes {
        for (id, path) in &entries {
            if matched.contains(id) {
                continue;
            }
            let s = &synced[id];
            let fp = s.fingerprint;
            let at_path = by_path.get(&normalized_paths[id]);
            // Only an item spelled the same blocks: a file replaced in place keeps its name,
            // while one differing in case is another file (possible on Linux).
            let path_empty = at_path.is_none_or(|c| {
                c.iter().all(|&i| {
                    items[i].kind != s.node.kind
                        || assigned[i].is_some()
                        || !same_spelling(&items[i].path, path)
                })
            });
            let candidates = match pass {
                1 | 4 => at_path,
                3 if !path_empty => None,
                _ => fp.and_then(|f| by_inode.get(&f.inode)),
            };
            let Some(candidates) = candidates else {
                continue;
            };
            let mut free: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|&i| assigned[i].is_none() && items[i].kind == s.node.kind)
                .filter(|&i| match pass {
                    1 => fp.is_some_and(|f| f.inode == items[i].fingerprint.inode),
                    2 => s.node.is_dir() || fp == Some(items[i].fingerprint),
                    // Path alone is weak: only with the same spelling.
                    4 => same_spelling(&items[i].path, path),
                    _ => true,
                })
                .collect();
            free.sort_by_key(|&i| items[i].path != *path);
            if let Some(&i) = free.first() {
                assigned[i] = Some(*id);
                matched.insert(*id);
                if pass == 4 && fp.is_none_or(|f| f.inode != items[i].fingerprint.inode) {
                    by_path_only.insert(*id);
                }
            }
        }
    }

    for slot in assigned.iter_mut().filter(|s| s.is_none()) {
        *slot = Some(new_id());
    }

    let mut id_at_path: HashMap<&[String], EntryId> = HashMap::new();
    let mut result = Matched::default();
    for (i, item) in items.iter().enumerate() {
        let id = assigned[i].expect("every item has an id");
        id_at_path.insert(&item.path, id);
        let parent = match item.path.len() {
            1 => EntryId::ROOT,
            n => id_at_path[&item.path[..n - 1]],
        };
        let base = synced.get(&id);
        let (content, mtime_ns) = match (item.kind, base) {
            (EntryKind::Dir, Some(b)) => (None, b.node.mtime_ns),
            (EntryKind::Dir, None) => (None, item.fingerprint.mtime_ns),
            (EntryKind::File, Some(b))
                if b.fingerprint == Some(item.fingerprint) && b.node.content.is_some() =>
            {
                // Unchanged since the last sync, so not read. Only the mode can have moved.
                let mut content = b.node.content.clone().expect("checked");
                content.exec = item.exec;
                (Some(content), b.node.mtime_ns)
            }
            (EntryKind::File, _) => {
                result.needs_content.push((id, item.path.clone()));
                (None, item.fingerprint.mtime_ns)
            }
        };
        result.local.insert(
            id,
            LocalView {
                node: Node {
                    id,
                    parent,
                    name: item.name().to_owned(),
                    kind: item.kind,
                    mtime_ns,
                    content,
                },
                fingerprint: item.fingerprint,
                by_path_only: by_path_only.contains(&id),
            },
        );
    }
    result
}

/// The synced entries a sync leaves as they were last synced, on both sides, because the
/// scan skipped them (sync-safety, *Skipped items are never deleted*):
/// - the entry at a skipped item's path;
/// - the entry a skipped name was, renamed to a name that fails the rules: the same inode,
///   and for a file the same size and modification time, as for an unchanged file moved.
///   A link or a special file is never a synced item renamed, though it may reuse the
///   inode of one deleted;
/// - a synced file whose contents could not be read (`unread`);
/// - everything below a held folder.
///
/// An entry something on disk was matched to is never held: it was moved, and the skipped
/// item took its old place.
pub fn held(
    skipped: &[Skipped],
    unread: &[EntryId],
    synced: &SyncedTree,
    local: &LocalTree,
) -> Held {
    let mut by_path: HashMap<Vec<String>, Vec<EntryId>> = HashMap::new();
    let mut by_inode: HashMap<u64, Vec<EntryId>> = HashMap::new();
    for (id, s) in synced {
        if local.contains_key(id) {
            continue;
        }
        if let Some(path) = synced_path(synced, *id) {
            by_path.entry(normalized(&path)).or_default().push(*id);
        }
        if let Some(f) = s.fingerprint {
            by_inode.entry(f.inode).or_default().push(*id);
        }
    }
    let mut held: HashSet<EntryId> = unread
        .iter()
        .filter(|id| synced.contains_key(id))
        .copied()
        .collect();
    let mut items = HashSet::new();
    for (i, item) in skipped.iter().enumerate() {
        let at_path = item
            .components
            .as_ref()
            .and_then(|p| by_path.get(&normalized(p)));
        let renamed: Vec<EntryId> = match (&item.reason, item.fingerprint) {
            (SkipReason::InvalidName(_), Some(found)) => by_inode
                .get(&found.inode)
                .into_iter()
                .flatten()
                .filter(|id| {
                    let s = &synced[*id];
                    s.node.is_dir() || s.fingerprint == Some(found)
                })
                .copied()
                .collect(),
            _ => Vec::new(),
        };
        for ids in at_path.into_iter().chain([&renamed]) {
            if !ids.is_empty() {
                held.extend(ids);
                items.insert(i);
            }
        }
    }
    loop {
        let below: Vec<EntryId> = synced
            .iter()
            .filter(|(id, s)| {
                !held.contains(id) && !local.contains_key(id) && held.contains(&s.node.parent)
            })
            .map(|(id, _)| *id)
            .collect();
        if below.is_empty() {
            return Held {
                entries: held,
                items,
            };
        }
        held.extend(below);
    }
}

/// What [`held`] found.
#[derive(Debug, Default)]
pub struct Held {
    /// The synced entries held.
    pub entries: HashSet<EntryId>,
    /// The skipped items, by their index, that hold an entry.
    pub items: HashSet<usize>,
}

// ---- The plan -------------------------------------------------------------------------------

/// Where an entry's target position came from, which decides who keeps a contested name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Base,
    Remote,
    Local,
}

/// An entry that stops claiming an inode (see [`Plan::releases`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Release {
    pub owner: EntryId,
    /// Forget its row entirely rather than only its inode.
    pub forget: bool,
}

/// A conflict the run resolves by keeping both versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The entry that keeps the name, with the server's version.
    pub kept: EntryId,
    /// The conflicted copy holding this computer's version.
    pub copy: EntryId,
}

/// One step on disk. Paths are below the folder root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskStep {
    /// Move an item that must move into its own slot under `.klenba/tmp`, so the moves
    /// that follow never collide or loop. `to` is where it is going: a run that stops
    /// before it gets there puts it there first thing next time. The last `new_folders`
    /// folders on the way are ones the plan creates, which that may create too.
    Stash {
        id: EntryId,
        from: Vec<String>,
        to: Vec<String>,
        new_folders: usize,
    },
    /// Remove an item, if it still has the fingerprint it was scanned with (files) or is
    /// empty (folders).
    Delete {
        id: EntryId,
        path: Vec<String>,
        kind: EntryKind,
        fingerprint: Fingerprint,
    },
    /// Move a stashed item, stashed under `name`, to its place.
    Unstash {
        id: EntryId,
        name: String,
        to: Vec<String>,
    },
    /// Make a folder, or download a file, that is not on disk yet.
    Create { id: EntryId, to: Vec<String> },
    /// Replace a file's content with the target content, if the file still has the
    /// fingerprint it was scanned with.
    Download {
        id: EntryId,
        path: Vec<String>,
        fingerprint: Fingerprint,
    },
    /// Only the executable bit changes.
    SetExec {
        id: EntryId,
        path: Vec<String>,
        exec: bool,
    },
}

impl DiskStep {
    pub fn id(&self) -> EntryId {
        match self {
            DiskStep::Stash { id, .. }
            | DiskStep::Delete { id, .. }
            | DiskStep::Unstash { id, .. }
            | DiskStep::Create { id, .. }
            | DiskStep::Download { id, .. }
            | DiskStep::SetExec { id, .. } => *id,
        }
    }
}

/// The folder in `.klenba/tmp` an item is stashed in.
pub fn stash_slot(id: EntryId) -> Vec<String> {
    vec![
        WORK_DIR.to_owned(),
        "tmp".to_owned(),
        format!("{STASH_PREFIX}{}", id.to_hex()),
    ]
}

pub const STASH_PREFIX: &str = "move-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Create,
    Update,
    Move,
    Delete,
}

/// One operation to commit. `node` is the entry as it is after the operation (for a
/// delete, as it was), which is what its metadata describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStep {
    pub kind: StepKind,
    pub node: Node,
}

/// Everything a run should do.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// The state both sides should end in.
    pub target: BTreeMap<EntryId, Node>,
    /// The disk as matched, with local versions moved to the IDs they end up under.
    pub local: LocalTree,
    /// The server's tree as the plan used it (entries that cannot be read stand at their
    /// synced state), with the revisions to commit against.
    pub remote: HashMap<EntryId, RemoteNode>,
    /// Disk steps that run first: moves, deletions and new items.
    pub disk: Vec<DiskStep>,
    /// Server steps, which run next.
    pub server: Vec<ServerStep>,
    /// Disk steps that run last: new content for files already in place. After the
    /// server steps, so that a file whose inode a download replaces is already recorded
    /// at the path it is found at.
    pub downloads: Vec<DiskStep>,
    pub conflicts: Vec<Conflict>,
    /// Synced entries that end up nowhere.
    pub forget: Vec<EntryId>,
    /// Local versions that live on under another entry ID, in the order they moved.
    pub rekeyed: Vec<(EntryId, EntryId)>,
    /// Files that were changing while they were read, whose content is unknown, and held
    /// entries ([`held`]): nothing about them is recorded.
    pub busy: HashSet<EntryId>,
    /// Local items that, once placed, take over the inode another synced entry was
    /// recorded with: that entry stays and must stop claiming it. The server's version in
    /// a conflict has nothing left on disk, so its row goes and it is downloaded as new;
    /// an entry the item was mistaken for keeps its row without the inode. An entry that
    /// lives on as the item keeps its claim, so what is inside it still looks unmoved.
    pub releases: HashMap<EntryId, Release>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.disk.is_empty() && self.server.is_empty() && self.downloads.is_empty()
    }

    /// The entry that `forgotten` may only be forgotten together with: the one its local
    /// version now lives on as. Forgetting it earlier would make what is inside it look
    /// moved.
    pub fn forget_with(&self, forgotten: EntryId) -> Option<EntryId> {
        let mut current = forgotten;
        for _ in 0..self.rekeyed.len() {
            match self.rekeyed.iter().find(|(from, _)| *from == current) {
                Some((_, to)) => current = *to,
                None => break,
            }
        }
        (current != forgotten).then_some(current)
    }
}

pub struct PlanInput<'a> {
    pub local: LocalTree,
    pub synced: &'a SyncedTree,
    pub remote: &'a RemoteTree,
    /// This computer's name, for conflicted copies.
    pub device: &'a str,
    /// Today, as `YYYY-MM-DD`, for conflicted copies.
    pub date: &'a str,
    /// Synced entries left as they were last synced, on both sides ([`held`]).
    pub held: HashSet<EntryId>,
}

/// Names the server holds only while entries swap places.
pub const TEMP_PREFIX: &str = ".klenba-tmp-";

fn temp_name(id: EntryId) -> String {
    format!("{TEMP_PREFIX}{}", id.to_hex())
}

/// Steps 2 and 3: the target state and the steps to reach it. `new_id` is only used in the
/// rare case that an ID derived for a local version is already taken by something else.
/// An error only if planning does not settle, which each pass is meant to rule out: the
/// sync stops and says so, rather than the process.
pub fn plan(
    input: PlanInput<'_>,
    new_id: &mut dyn FnMut() -> EntryId,
) -> crate::error::Result<Plan> {
    let PlanInput {
        mut local,
        synced,
        remote,
        device,
        date,
        held,
    } = input;

    // A held entry stands as last synced here, whatever is on disk at its path.
    for id in &held {
        let s = &synced[id];
        local.insert(
            *id,
            LocalView {
                node: s.node.clone(),
                fingerprint: s.fingerprint.unwrap_or(Fingerprint {
                    size: 0,
                    mtime_ns: 0,
                    inode: 0,
                }),
                by_path_only: false,
            },
        );
    }

    // A file whose content is unknown (busy) counts as unchanged; a new one waits.
    local.retain(|id, view| {
        view.node.is_dir() || view.node.content.is_some() || synced.contains_key(id)
    });
    let mut busy = HashSet::new();
    for (id, view) in local.iter_mut() {
        if !view.node.is_dir() && view.node.content.is_none() {
            view.node.content = synced[id].node.content.clone();
            busy.insert(*id);
        }
    }
    busy.extend(held.iter().copied());
    let remote = effective_remote(remote, synced, &held);

    // A local version moved to an ID the server already has (an earlier run committed it
    // and stopped) is that entry from the start, so that what is inside it is matched to
    // what the server has inside it too.
    let mut moved_first: Vec<(EntryId, EntryId)> = Vec::new();
    for _ in 0..10 {
        let mut plan = plan_once(local.clone(), synced, remote.clone(), device, date, new_id);
        let known: Vec<(EntryId, EntryId)> = plan
            .rekeyed
            .iter()
            .filter(|(from, to)| local.contains_key(from) && plan.remote.contains_key(to))
            .copied()
            .collect();
        if known.is_empty() {
            moved_first.append(&mut plan.rekeyed);
            plan.rekeyed = moved_first;
            plan.busy = busy;
            let claims: HashMap<u64, EntryId> = synced
                .iter()
                .filter_map(|(id, s)| s.fingerprint.map(|f| (f.inode, *id)))
                .collect();
            for (id, view) in &plan.local {
                if let Some(&owner) = claims.get(&view.fingerprint.inode)
                    && owner != *id
                    && !(plan.forget.contains(&owner) && plan.forget_with(owner) == Some(*id))
                {
                    let forget = plan
                        .conflicts
                        .iter()
                        .any(|c| c.kept == owner && c.copy == *id);
                    plan.releases.insert(*id, Release { owner, forget });
                }
            }
            return Ok(plan);
        }
        for (from, to) in known {
            rekey(&mut local, from, to);
            moved_first.push((from, to));
        }
    }
    Err(Error::other(
        "the sync could not settle on a plan after 10 passes; this is a bug in klenba",
    ))
}

fn plan_once(
    mut local: LocalTree,
    synced: &SyncedTree,
    remote: HashMap<EntryId, RemoteNode>,
    device: &str,
    date: &str,
    new_id: &mut dyn FnMut() -> EntryId,
) -> Plan {
    unify_new_entries(&mut local, synced, &remote);

    let mut merge = Merge {
        synced,
        remote: &remote,
        local: &local,
        target: BTreeMap::new(),
        rekeys: Vec::new(),
        conflicts: Vec::new(),
        copies: HashSet::new(),
    };
    let mut ids: Vec<EntryId> = synced
        .keys()
        .chain(local.keys())
        .chain(remote.keys())
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    ids.sort();
    for id in ids {
        merge.entry(id, new_id);
    }
    let Merge {
        mut target,
        mut rekeys,
        conflicts,
        copies,
        ..
    } = merge;

    for (from, to) in &rekeys {
        rekey(&mut local, *from, *to);
        if !target.contains_key(from) {
            for (node, _) in target.values_mut() {
                if node.parent == *from {
                    node.parent = *to;
                }
            }
        }
    }

    for _ in 0..100 {
        fix_missing_parents(&mut target, &mut local, &mut rekeys, &remote, synced);
        if !break_cycles(&mut target, synced, &remote) {
            break;
        }
    }
    resolve_names(&mut target, &copies, device, date);

    let target: BTreeMap<EntryId, Node> = target
        .into_iter()
        .map(|(id, (node, _))| (id, node))
        .collect();
    let server = order_server(&target, &remote);
    let (disk, downloads) = order_disk(&target, &local);
    let mut forget: Vec<EntryId> = synced
        .keys()
        .filter(|id| !target.contains_key(id))
        .copied()
        .collect();
    forget.sort();
    Plan {
        target,
        local,
        remote,
        disk,
        server,
        downloads,
        conflicts,
        forget,
        rekeyed: rekeys,
        busy: HashSet::new(),
        releases: HashMap::new(),
    }
}

/// The server's tree as the planner uses it. An unreadable entry stands at its synced
/// state; an entry below an unreadable one it has never synced is left out. A held entry
/// stands at its synced state too, and so does each folder above it the server deleted,
/// so that it keeps its place.
fn effective_remote(
    remote: &RemoteTree,
    synced: &SyncedTree,
    held: &HashSet<EntryId>,
) -> HashMap<EntryId, RemoteNode> {
    let mut nodes = remote.live.clone();
    let as_synced = |s: &SyncedNode| RemoteNode {
        node: s.node.clone(),
        rev: s.rev,
    };
    for id in &remote.unreadable {
        if let Some(s) = synced.get(id) {
            nodes.insert(*id, as_synced(s));
        }
    }
    for id in held {
        nodes.insert(*id, as_synced(&synced[id]));
        let mut parent = synced[id].node.parent;
        for _ in 0..synced.len() {
            let Some(s) = synced.get(&parent) else {
                break;
            };
            nodes.entry(parent).or_insert_with(|| as_synced(s));
            parent = s.node.parent;
        }
    }
    for _ in 0..100 {
        let broken: Vec<EntryId> = nodes
            .keys()
            .filter(|id| {
                path_of(**id, |e| {
                    nodes.get(&e).map(|r| (r.node.parent, r.node.name.clone()))
                })
                .is_none()
            })
            .copied()
            .collect();
        if broken.is_empty() {
            break;
        }
        for id in broken {
            match synced.get(&id) {
                Some(s) if nodes[&id].node != s.node => {
                    nodes.insert(
                        id,
                        RemoteNode {
                            node: s.node.clone(),
                            rev: s.rev,
                        },
                    );
                }
                _ => {
                    nodes.remove(&id);
                }
            }
        }
    }
    nodes
}

/// An ID for a local version that needs a new entry, derived from where it came from so
/// that planning the same situation again gives the same ID.
fn derived_id(from: EntryId, rev: u64, purpose: &str, content: Option<&Content>) -> EntryId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"klenba sync derived entry id v1\0");
    hasher.update(purpose.as_bytes());
    hasher.update(from.as_bytes());
    hasher.update(&rev.to_le_bytes());
    if let Some(content) = content {
        for chunk in &content.chunks {
            hasher.update(chunk.id.as_bytes());
        }
    }
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    EntryId::from_bytes(bytes)
}

fn same_data(a: &Option<Content>, b: &Option<Content>) -> bool {
    a.as_ref().map(|c| &c.chunks) == b.as_ref().map(|c| &c.chunks)
}

/// Whether `node` differs from `base` in position or content.
fn changed(node: &Node, base: &Node) -> bool {
    !node.same_place(base) || node.content != base.content
}

struct Merge<'a> {
    synced: &'a SyncedTree,
    remote: &'a HashMap<EntryId, RemoteNode>,
    local: &'a LocalTree,
    target: BTreeMap<EntryId, (Node, Origin)>,
    /// Local versions that end up under another ID, in the order to apply them.
    rekeys: Vec<(EntryId, EntryId)>,
    conflicts: Vec<Conflict>,
    /// Entries that must take a conflicted-copy name.
    copies: HashSet<EntryId>,
}

impl Merge<'_> {
    fn entry(&mut self, id: EntryId, new_id: &mut dyn FnMut() -> EntryId) {
        let synced = self.synced.get(&id);
        let b = synced.map(|s| &s.node);
        let l = self.local.get(&id).map(|v| v.node.clone());
        let r = self.remote.get(&id).map(|r| unparked(&r.node, b));
        match (b, l, r) {
            (None, None, None) | (Some(_), None, None) => {}
            (None, Some(l), None) => {
                self.target.insert(id, (l, Origin::Local));
            }
            (None, None, Some(r)) => {
                self.target.insert(id, (r, Origin::Remote));
            }
            (None, Some(l), Some(r)) => {
                // New on both sides at the same path (unified before the merge): the
                // same entry if the data matches, a conflict otherwise.
                if !r.is_dir() && !same_data(&l.content, &r.content) {
                    let copy = derived_id(id, 0, "conflicted copy", l.content.as_ref());
                    self.local_version_to(
                        id,
                        copy,
                        &l,
                        (l.parent, l.name.clone()),
                        Some(id),
                        new_id,
                    );
                }
                self.target.insert(id, (r, Origin::Remote));
            }
            (Some(b), None, Some(r)) => {
                // Deleted here. A change there wins over the deletion.
                if changed(&r, b) {
                    self.target.insert(id, (r, Origin::Remote));
                }
            }
            (Some(b), Some(l), None) => {
                // Deleted there. A change here wins, as a new entry.
                if changed(&l, b) {
                    let rev = synced.map_or(0, |s| s.rev);
                    let fresh = derived_id(id, rev, "recreated", None);
                    self.local_version_to(id, fresh, &l, (l.parent, l.name.clone()), None, new_id);
                }
            }
            (Some(b), Some(l), Some(r)) => {
                let (parent, name, origin) = if !r.same_place(b) {
                    (r.parent, r.name.clone(), Origin::Remote)
                } else if !l.same_place(b) {
                    (l.parent, l.name.clone(), Origin::Local)
                } else {
                    (b.parent, b.name.clone(), Origin::Base)
                };
                let mut node = Node {
                    id,
                    parent,
                    name,
                    kind: b.kind,
                    mtime_ns: b.mtime_ns,
                    content: None,
                };
                if !b.is_dir() {
                    let (bc, lc, rc) = (content_of(b), content_of(&l), content_of(&r));
                    let local_data = lc.chunks != bc.chunks;
                    let remote_data = rc.chunks != bc.chunks;
                    let exec = if lc.exec != bc.exec { lc.exec } else { rc.exec };
                    let (data, mtime_ns, exec) = match (local_data, remote_data) {
                        (false, false) => (bc, b.mtime_ns, exec),
                        (true, false) => (lc, l.mtime_ns, exec),
                        (false, true) => (rc, r.mtime_ns, exec),
                        (true, true) if lc.chunks == rc.chunks => (rc, r.mtime_ns, exec),
                        (true, true) => {
                            // Both edited: the server's version stays exactly as the server
                            // has it, and this computer's version, moved or not, becomes a
                            // conflicted copy where this computer has it.
                            let rev = synced.map_or(0, |s| s.rev);
                            let copy = derived_id(id, rev, "conflicted copy", Some(lc));
                            let place = (l.parent, l.name.clone());
                            self.local_version_to(id, copy, &l, place, Some(id), new_id);
                            self.target.insert(id, (r, Origin::Remote));
                            return;
                        }
                    };
                    node.content = Some(Content {
                        size: data.size,
                        exec,
                        chunks: data.chunks.clone(),
                    });
                    node.mtime_ns = mtime_ns;
                }
                self.target.insert(id, (node, origin));
            }
        }
    }

    /// Moves this computer's version of `from` to the entry `to`, placed at `place`. With
    /// `kept`, it is a conflicted copy of that entry and takes a conflicted-copy name.
    fn local_version_to(
        &mut self,
        from: EntryId,
        to: EntryId,
        l: &Node,
        place: (EntryId, String),
        kept: Option<EntryId>,
        new_id: &mut dyn FnMut() -> EntryId,
    ) {
        self.rekeys.push((from, to));
        if let Some(existing) = self.remote.get(&to) {
            // Made by an earlier run that stopped before recording it: the same entry.
            let r = existing.node.clone();
            if !r.is_dir() && !same_data(&l.content, &r.content) {
                // Changed again since: keep this version too.
                let again = new_id();
                self.local_version_to(to, again, l, (r.parent, r.name.clone()), Some(to), new_id);
            }
            self.target.insert(to, (r, Origin::Remote));
            return;
        }
        let mut node = l.clone();
        node.id = to;
        (node.parent, node.name) = place;
        self.target.insert(to, (node, Origin::Local));
        if let Some(kept) = kept {
            self.copies.insert(to);
            self.conflicts.push(Conflict { kept, copy: to });
        }
    }
}

fn content_of(node: &Node) -> &Content {
    node.content.as_ref().expect("files have content")
}

/// The server's node, except that a temporary name left by an interrupted run counts as
/// the synced position.
fn unparked(r: &Node, b: Option<&Node>) -> Node {
    let mut node = r.clone();
    if let Some(b) = b
        && r.name.starts_with(TEMP_PREFIX)
    {
        node.parent = b.parent;
        node.name = b.name.clone();
    }
    node
}

/// Gives a local item another entry ID, taking its contents along.
fn rekey(local: &mut LocalTree, from: EntryId, to: EntryId) {
    if let Some(mut view) = local.remove(&from) {
        view.node.id = to;
        local.insert(to, view);
    }
    for view in local.values_mut() {
        if view.node.parent == from {
            view.node.parent = to;
        }
    }
}

/// A new item on disk in the same place (folder and normalized name) as a server entry
/// that is not on disk is that entry: a first sync, or a run that stopped after committing
/// it, or after downloading it, before recording either. So is an item matched to a
/// synced entry by path alone (another inode is there now) if it holds exactly the data
/// of the server entry now in that place: the server cannot have both there, so it is
/// that entry's download, and the synced entry, deleted or moved away on the server, is
/// missing here.
fn unify_new_entries(
    local: &mut LocalTree,
    synced: &SyncedTree,
    remote: &HashMap<EntryId, RemoteNode>,
) {
    let mut by_place: HashMap<(EntryId, String), EntryId> = remote
        .iter()
        .filter(|(id, _)| !local.contains_key(id))
        .map(|(id, r)| ((r.node.parent, normalize(&r.node.name)), *id))
        .collect();
    // Folders first: once a folder is unified, its contents are found under its new ID.
    let depth = |local: &LocalTree, id: EntryId| {
        path_of(id, |e| {
            local.get(&e).map(|v| (v.node.parent, v.node.name.clone()))
        })
        .map_or(0, |p| p.len())
    };
    let mut candidates: Vec<(usize, EntryId)> = local
        .iter()
        .filter(|(id, v)| (!synced.contains_key(id) && !remote.contains_key(id)) || v.by_path_only)
        .map(|(id, _)| (depth(local, *id), *id))
        .collect();
    candidates.sort();
    for (_, id) in candidates {
        let view = &local[&id];
        let place = (view.node.parent, normalize(&view.node.name));
        let Some(&rid) = by_place.get(&place) else {
            continue;
        };
        let r = &remote[&rid].node;
        let same = r.kind == view.node.kind
            && (!synced.contains_key(&id)
                || r.is_dir()
                || same_data(&r.content, &view.node.content));
        if same && !local.contains_key(&rid) {
            by_place.remove(&place);
            rekey(local, id, rid);
        }
    }
}

/// Every target entry's parent must be in the target too. A folder deleted on one side
/// while something new appeared in it on the other survives: the server's version, or
/// this computer's as a new entry.
fn fix_missing_parents(
    target: &mut BTreeMap<EntryId, (Node, Origin)>,
    local: &mut LocalTree,
    rekeys: &mut Vec<(EntryId, EntryId)>,
    remote: &HashMap<EntryId, RemoteNode>,
    synced: &SyncedTree,
) {
    for _ in 0..10_000 {
        let mut missing: Vec<EntryId> = target
            .values()
            .map(|(n, _)| n.parent)
            .filter(|p| *p != EntryId::ROOT && !target.contains_key(p))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if missing.is_empty() {
            return;
        }
        missing.sort();
        for parent in missing {
            let replacement = if let Some(r) = remote.get(&parent) {
                target.insert(parent, (r.node.clone(), Origin::Remote));
                parent
            } else if let Some(view) = local.get(&parent).cloned() {
                let rev = synced.get(&parent).map_or(0, |s| s.rev);
                let fresh = derived_id(parent, rev, "recreated", None);
                rekey(local, parent, fresh);
                rekeys.push((parent, fresh));
                let mut node = view.node;
                node.id = fresh;
                target.insert(fresh, (node, Origin::Local));
                fresh
            } else {
                EntryId::ROOT
            };
            for (child, _) in target.values_mut() {
                if child.parent == parent {
                    child.parent = replacement;
                }
            }
        }
    }
}

/// Two moves, one on each side, can put folders inside each other. Undoes this
/// computer's moves in a cycle. Returns whether anything changed.
fn break_cycles(
    target: &mut BTreeMap<EntryId, (Node, Origin)>,
    synced: &SyncedTree,
    remote: &HashMap<EntryId, RemoteNode>,
) -> bool {
    let mut changed = false;
    for _ in 0..10_000 {
        let Some(members) = find_cycle(target) else {
            return changed;
        };
        changed = true;
        let mut reverted = false;
        for id in &members {
            let (node, origin) = target.get_mut(id).expect("cycle members are targets");
            if *origin == Origin::Local {
                let back = remote
                    .get(id)
                    .map(|r| &r.node)
                    .or(synced.get(id).map(|s| &s.node));
                match back {
                    Some(back) => {
                        node.parent = back.parent;
                        node.name = back.name.clone();
                    }
                    None => node.parent = EntryId::ROOT,
                }
                *origin = Origin::Base;
                reverted = true;
            }
        }
        if !reverted {
            target.get_mut(&members[0]).expect("member").0.parent = EntryId::ROOT;
        }
    }
    changed
}

fn find_cycle(target: &BTreeMap<EntryId, (Node, Origin)>) -> Option<Vec<EntryId>> {
    let mut done: HashSet<EntryId> = HashSet::new();
    for start in target.keys() {
        let mut chain: Vec<EntryId> = Vec::new();
        let mut current = *start;
        while current != EntryId::ROOT && !done.contains(&current) {
            if let Some(pos) = chain.iter().position(|c| *c == current) {
                return Some(chain[pos..].to_vec());
            }
            chain.push(current);
            match target.get(&current) {
                Some((node, _)) => current = node.parent,
                None => break,
            }
        }
        done.extend(chain);
    }
    None
}

/// Keeps names unique per folder. The unchanged or the server's position keeps a
/// contested name; the others, and every conflicted copy, get a conflicted-copy name.
fn resolve_names(
    target: &mut BTreeMap<EntryId, (Node, Origin)>,
    copies: &HashSet<EntryId>,
    device: &str,
    date: &str,
) {
    let mut groups: BTreeMap<(EntryId, String), Vec<EntryId>> = BTreeMap::new();
    for (id, (node, _)) in target.iter() {
        groups
            .entry((node.parent, normalize(&node.name)))
            .or_default()
            .push(*id);
    }
    let mut taken: HashMap<EntryId, HashSet<String>> = HashMap::new();
    for (parent, key) in groups.keys() {
        taken.entry(*parent).or_default().insert(key.clone());
    }
    for ((parent, _), mut members) in groups {
        members.sort_by(|a, b| {
            let (na, oa) = &target[a];
            let (nb, ob) = &target[b];
            (copies.contains(a), oa, &na.name, a).cmp(&(copies.contains(b), ob, &nb.name, b))
        });
        let keep_first = !copies.contains(&members[0]);
        for (i, id) in members.iter().enumerate() {
            if i == 0 && keep_first {
                continue;
            }
            let (node, _) = target.get_mut(id).expect("member");
            let names = taken.entry(parent).or_default();
            for n in 1.. {
                let candidate = conflicted_copy_name(&node.name, node.is_dir(), device, date, n);
                if names.insert(normalize(&candidate)) {
                    node.name = candidate;
                    break;
                }
            }
        }
    }
}

/// `<stem> (conflicted copy, <device> <date>)<extension>`, with ` <n>` after the
/// parenthesis from the second copy on. Folders and dotfiles have no extension. Long
/// names are shortened to stay within the name limit.
pub fn conflicted_copy_name(name: &str, is_dir: bool, device: &str, date: &str, n: u32) -> String {
    let device: String = device
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_".contains(c) {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let device = device.trim();
    let device = if device.is_empty() { "unknown" } else { device };
    let number = if n > 1 {
        format!(" {n}")
    } else {
        String::new()
    };
    let suffix = format!(" (conflicted copy, {device} {date}){number}");
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir && name.len() - dot + suffix.len() < MAX_NAME_BYTES / 2 => {
            name.split_at(dot)
        }
        _ => (name, ""),
    };
    let mut stem = stem.to_owned();
    while stem.len() + suffix.len() + ext.len() > MAX_NAME_BYTES {
        stem.pop();
    }
    format!("{stem}{suffix}{ext}")
}

/// Every target entry's path.
pub fn paths(target: &BTreeMap<EntryId, Node>) -> HashMap<EntryId, Vec<String>> {
    target
        .keys()
        .filter_map(|id| {
            path_of(*id, |e| target.get(&e).map(|n| (n.parent, n.name.clone()))).map(|p| (*id, p))
        })
        .collect()
}

// ---- Recording progress ---------------------------------------------------------------------

/// Where an entry is on disk while a plan is carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDisk {
    Absent,
    At(Node),
    /// Moved out of the way, on its way to its place.
    Stashed,
}

/// What to do with an entry's synced row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Put(SyncedNode),
    Remove,
}

/// Follows a plan as it is carried out, step by step, and says what to record after each
/// step. The synced row it gives an entry holds, for each of its position, data and mode,
/// what the disk and the server now agree on, and where they do not agree yet, what it
/// was at the last sync. A run that stops at any point therefore leaves the next run
/// exactly the changes still to carry out, on the side that still needs them.
pub struct Progress<'a> {
    plan: &'a Plan,
    disk: HashMap<EntryId, OnDisk>,
    /// Each file's fingerprint as the run read or wrote it: the scan's, or a placed
    /// download's, taken before its rename. Never the disk's at a later moment, which
    /// could stand for an edit made since.
    fingerprints: HashMap<EntryId, Fingerprint>,
    server: HashMap<EntryId, (Node, u64)>,
}

impl<'a> Progress<'a> {
    pub fn new(plan: &'a Plan) -> Progress<'a> {
        Progress {
            plan,
            disk: plan
                .local
                .iter()
                .map(|(id, v)| (*id, OnDisk::At(v.node.clone())))
                .collect(),
            fingerprints: plan
                .local
                .iter()
                .map(|(id, v)| (*id, v.fingerprint))
                .collect(),
            server: plan
                .remote
                .iter()
                .map(|(id, r)| (*id, (r.node.clone(), r.rev)))
                .collect(),
        }
    }

    /// Notes the fingerprint of the file a create or download put in place for `id`.
    pub fn placed(&mut self, id: EntryId, fingerprint: Fingerprint) {
        self.fingerprints.insert(id, fingerprint);
    }

    /// The fingerprint of the file `id` was read or written as, if the run knows one.
    pub fn fingerprint(&self, id: EntryId) -> Option<Fingerprint> {
        self.fingerprints.get(&id).copied()
    }

    /// Notes that a disk step is done.
    pub fn disk_done(&mut self, step: &DiskStep) {
        let id = step.id();
        let target = self.plan.target.get(&id);
        let state = self.disk.remove(&id).unwrap_or(OnDisk::Absent);
        let state = match (step, state, target) {
            (DiskStep::Stash { .. }, _, _) => OnDisk::Stashed,
            (DiskStep::Delete { .. }, _, _) => OnDisk::Absent,
            (DiskStep::Create { .. }, _, Some(t)) => OnDisk::At(t.clone()),
            (DiskStep::Unstash { .. }, OnDisk::Stashed, Some(t)) => {
                let mut node = self.plan.local[&id].node.clone();
                node.parent = t.parent;
                node.name = t.name.clone();
                OnDisk::At(node)
            }
            (DiskStep::Download { .. }, OnDisk::At(mut node), Some(t)) => {
                node.content = t.content.clone();
                node.mtime_ns = t.mtime_ns;
                OnDisk::At(node)
            }
            (DiskStep::SetExec { exec, .. }, OnDisk::At(mut node), _) => {
                if let Some(content) = node.content.as_mut() {
                    content.exec = *exec;
                }
                OnDisk::At(node)
            }
            (_, state, _) => state,
        };
        self.disk.insert(id, state);
    }

    /// Notes that a server step is done, and the revision it produced.
    pub fn server_done(&mut self, step: &ServerStep, rev: u64) {
        match step.kind {
            StepKind::Delete => {
                self.server.remove(&step.node.id);
            }
            _ => {
                self.server.insert(step.node.id, (step.node.clone(), rev));
            }
        }
    }

    /// The entry as it is on disk now, with its path, if it is in place.
    pub fn on_disk(&self, id: EntryId) -> Option<(Node, Vec<String>)> {
        let OnDisk::At(node) = self.disk.get(&id)? else {
            return None;
        };
        let path = path_of(id, |e| match self.disk.get(&e) {
            Some(OnDisk::At(n)) => Some((n.parent, n.name.clone())),
            _ => None,
        })?;
        Some((node.clone(), path))
    }

    /// What to record for `id` now. `fingerprint` is its item's, if it is there: for a file,
    /// the one it was read or written as (`Progress::fingerprint`), and for a folder, the
    /// disk's now.
    pub fn record(
        &self,
        id: EntryId,
        synced: &SyncedTree,
        fingerprint: Option<Fingerprint>,
    ) -> Vec<(EntryId, Record)> {
        if self.plan.busy.contains(&id) {
            return Vec::new();
        }
        let old = synced.get(&id);
        let mut records = Vec::new();
        let disk = self.disk.get(&id).unwrap_or(&OnDisk::Absent);
        match (disk, self.server.get(&id)) {
            (OnDisk::Absent, None) if old.is_some() && self.plan.forget_with(id).is_none() => {
                records.push((id, Record::Remove));
            }
            (OnDisk::At(d), Some((s, rev))) => {
                if let Some(row) = agreed(old, d, s, *rev, fingerprint)
                    && old != Some(&row)
                {
                    records.push((id, Record::Put(row)));
                    // Earlier IDs of this local version can go now that it is recorded.
                    for (from, _) in &self.plan.rekeyed {
                        if self.plan.forget.contains(from)
                            && self.plan.forget_with(*from) == Some(id)
                        {
                            records.push((*from, Record::Remove));
                        }
                    }
                }
            }
            _ => {}
        }
        if matches!(disk, OnDisk::At(_)) {
            for record in release(self.plan, id, synced)
                .into_iter()
                .chain(identity(self.plan, id, synced))
            {
                if !records.iter().any(|(i, _)| *i == record.0) {
                    records.push(record);
                }
            }
        }
        records
    }

    /// What to record just before a create or download for `id` renames its file into
    /// place, which will have `inode`: a hint that finds the file if the run stops before
    /// the step is recorded.
    pub fn about_to_place(
        &self,
        id: EntryId,
        synced: &SyncedTree,
        inode: u64,
    ) -> Option<(EntryId, Record)> {
        let mut row = synced.get(&id)?.clone();
        row.pending_inode = Some(inode);
        Some((id, Record::Put(row)))
    }

    /// Every entry with no steps at all, and what to record for it before any step runs.
    pub fn without_steps(&self) -> Vec<EntryId> {
        let with_steps: HashSet<EntryId> = self
            .plan
            .disk
            .iter()
            .chain(&self.plan.downloads)
            .map(DiskStep::id)
            .chain(self.plan.server.iter().map(|s| s.node.id))
            .collect();
        let mut ids: Vec<EntryId> = self
            .plan
            .target
            .keys()
            .chain(self.plan.forget.iter())
            .filter(|id| !with_steps.contains(id))
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        ids.sort();
        ids
    }
}

/// The synced entries whose local item now lives on as `id` (an edited entry the server
/// deleted, a folder recreated for new contents): forgotten once `id` is recorded.
fn replaced_by(plan: &Plan, id: EntryId) -> Vec<EntryId> {
    plan.rekeyed
        .iter()
        .map(|(from, _)| *from)
        .filter(|from| plan.forget.contains(from) && plan.forget_with(*from) == Some(id))
        .collect()
}

/// Records that the item with `inode` is what the entries in `replaces` stand for here:
/// until its own entry is recorded, they carry its inode, so the next run finds the same
/// item for them whatever else changed on disk.
fn identity_records(
    replaces: &[EntryId],
    synced: &SyncedTree,
    inode: u64,
) -> Vec<(EntryId, Record)> {
    let mut records = Vec::new();
    for from in replaces {
        if let Some(old) = synced.get(from) {
            let mut row = old.clone();
            if row.fingerprint.is_some_and(|f| f.inode != inode) {
                row.fingerprint = None;
            }
            row.pending_inode = Some(inode);
            if *old != row {
                records.push((*from, Record::Put(row)));
            }
        }
    }
    records
}

/// The record that makes `release.owner` stop claiming `inode`, if it still does.
fn release_record(release: Release, synced: &SyncedTree, inode: u64) -> Option<(EntryId, Record)> {
    let row = synced
        .get(&release.owner)
        .filter(|r| r.fingerprint.is_some_and(|f| f.inode == inode))?;
    if release.forget {
        return Some((release.owner, Record::Remove));
    }
    let mut row = row.clone();
    row.fingerprint = None;
    Some((release.owner, Record::Put(row)))
}

fn identity(plan: &Plan, id: EntryId, synced: &SyncedTree) -> Vec<(EntryId, Record)> {
    match plan.local.get(&id) {
        Some(local) => identity_records(&replaced_by(plan, id), synced, local.fingerprint.inode),
        None => Vec::new(),
    }
}

fn release(plan: &Plan, id: EntryId, synced: &SyncedTree) -> Option<(EntryId, Record)> {
    let release = *plan.releases.get(&id)?;
    release_record(release, synced, plan.local.get(&id)?.fingerprint.inode)
}

// ---- Stopped runs -----------------------------------------------------------------------------

/// What a run keeps about an item it stashes (in the `stash` table, written before the
/// stash's rename), so that the next run can put it back without the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashRecord {
    pub id: EntryId,
    pub from: Vec<String>,
    pub to: Vec<String>,
    /// How many of the last folders on the way to `to` the plan was creating.
    pub new_folders: usize,
    /// The entry that stops claiming the item's inode once it is at `to`.
    pub release: Option<Release>,
    /// The entries whose local item it is (see [`identity_records`]).
    pub replaces: Vec<EntryId>,
}

impl Plan {
    /// The record to keep for the stash step of `id`.
    pub fn stash_record(&self, id: EntryId) -> Option<StashRecord> {
        self.disk.iter().find_map(|step| match step {
            DiskStep::Stash {
                id: i,
                from,
                to,
                new_folders,
            } if *i == id => Some(StashRecord {
                id,
                from: from.clone(),
                to: to.clone(),
                new_folders: *new_folders,
                release: self.releases.get(&id).copied(),
                replaces: replaced_by(self, id),
            }),
            _ => None,
        })
    }
}

/// What to record once a stopped run's stashed item is back on disk (with `inode`, at its
/// destination or not): its entry and the entries it replaces know it by its inode, and
/// at its destination it releases the inode another entry claimed. Put back where it came
/// from, it is still what it was, and releases nothing.
pub fn recovery_records(
    stash: &StashRecord,
    synced: &SyncedTree,
    inode: u64,
    at_destination: bool,
) -> Vec<(EntryId, Record)> {
    let mut records: Vec<(EntryId, Record)> = Vec::new();
    if at_destination
        && let Some(record) = stash.release.and_then(|r| release_record(r, synced, inode))
    {
        records.push(record);
    }
    for record in identity_records(&stash.replaces, synced, inode) {
        if !records.iter().any(|(i, _)| *i == record.0) {
            records.push(record);
        }
    }
    if let Some(row) = synced.get(&stash.id)
        && row.pending_inode != Some(inode)
    {
        let mut row = row.clone();
        row.pending_inode = Some(inode);
        records.push((stash.id, Record::Put(row)));
    }
    records
}

/// The disk as stash recovery sees it. Paths are below the folder root.
pub trait StashDisk {
    /// What is at `path`, if anything.
    fn kind(&self, path: &[String]) -> Option<EntryKind>;
    fn is_empty_folder(&self, path: &[String]) -> bool;
    fn make_folder(&mut self, path: &[String]) -> std::result::Result<(), String>;
    fn remove_folder(&mut self, path: &[String]) -> std::result::Result<(), String>;
    /// Moves an item; `to` must be free.
    fn rename(&mut self, from: &[String], to: &[String]) -> std::result::Result<(), String>;
}

/// Where a stashed item went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub id: EntryId,
    pub place: Vec<String>,
    /// Where it was going, rather than back where it came from.
    pub at_destination: bool,
}

/// Puts back every item a stopped run left stashed, first thing in the next run, so that
/// the folder shows everything it holds before it is scanned.
///
/// First it decides which items go where they were going, finishing the moves the run
/// began: all of them, less any whose destination would not be free, or whose folders
/// would not be there (none existing, none brought by another item going to its own
/// destination, none the plan was creating), or that would land on the spot an item not
/// going to its destination came from; repeated until nothing changes. An empty folder an
/// item used to be inside, still at its destination, was on its way out and is removed.
/// Those go first, shallowest first; the rest go back where they came from, or to the same
/// spot inside a folder that was itself put somewhere else.
///
/// Returns where each went, and those that could not go anywhere: the run must not
/// continue then, since the folder would look like it lost them.
pub fn recover_stashes(
    stashes: &[StashRecord],
    disk: &mut dyn StashDisk,
) -> (Vec<Recovered>, Vec<EntryId>) {
    let slot = |s: &StashRecord| {
        let mut path = stash_slot(s.id);
        path.push(s.from.last().cloned().unwrap_or_default());
        path
    };
    let waiting: Vec<&StashRecord> = stashes
        .iter()
        .filter(|s| disk.kind(&slot(s)).is_some())
        .collect();
    let former_parent_leaving = |disk: &dyn StashDisk, s: &StashRecord| {
        disk.kind(&s.to) == Some(EntryKind::Dir)
            && s.from.starts_with(&s.to)
            && disk.is_empty_folder(&s.to)
    };

    // Which go where they were going.
    let mut going: Vec<&StashRecord> = waiting.clone();
    loop {
        let back: HashSet<&[String]> = waiting
            .iter()
            .filter(|s| !going.iter().any(|g| g.id == s.id))
            .map(|s| s.from.as_slice())
            .collect();
        let before = going.len();
        let snapshot = going.clone();
        // What is at `path` once every item going (but `except`) is in place.
        let kind_after =
            |disk: &dyn StashDisk, path: &[String], except: EntryId| -> Option<EntryKind> {
                let inside = snapshot
                    .iter()
                    .filter(|g| g.id != except && path.starts_with(&g.to))
                    .max_by_key(|g| g.to.len());
                match inside {
                    Some(g) => {
                        let mut at = slot(g);
                        at.extend_from_slice(&path[g.to.len()..]);
                        disk.kind(&at)
                    }
                    None => disk.kind(path),
                }
            };
        going.retain(|s| {
            let free = (kind_after(disk, &s.to, s.id).is_none() || former_parent_leaving(disk, s))
                && !back.contains(s.to.as_slice());
            let folders = (1..s.to.len()).all(|depth| {
                let folder = &s.to[..depth];
                match kind_after(disk, folder, s.id) {
                    Some(kind) => kind == EntryKind::Dir,
                    None => depth >= s.to.len() - s.new_folders && !back.contains(folder),
                }
            });
            free && folders
        });
        if going.len() == before {
            break;
        }
    }

    let mut placed: Vec<Recovered> = Vec::new();
    going.sort_by_key(|s| s.to.len());
    let mut left: Vec<&StashRecord> = waiting
        .iter()
        .filter(|s| !going.iter().any(|g| g.id == s.id))
        .copied()
        .collect();
    for s in going {
        if former_parent_leaving(disk, s) {
            let _ = disk.remove_folder(&s.to);
        }
        let ready = (1..s.to.len()).all(|depth| {
            disk.kind(&s.to[..depth]).is_some() || disk.make_folder(&s.to[..depth]).is_ok()
        });
        if ready && disk.kind(&s.to).is_none() && disk.rename(&slot(s), &s.to).is_ok() {
            placed.push(Recovered {
                id: s.id,
                place: s.to.clone(),
                at_destination: true,
            });
        } else {
            left.push(s);
        }
    }

    // The rest, back where they came from, in passes until none can move.
    left.sort_by_key(|s| s.from.len());
    loop {
        let before = left.len();
        for s in std::mem::take(&mut left) {
            let mut places = vec![s.from.clone()];
            for r in &placed {
                let was = &stashes
                    .iter()
                    .find(|x| x.id == r.id)
                    .expect("placed from stashes")
                    .from;
                if s.from.len() > was.len() && s.from.starts_with(was) {
                    let mut rebased = r.place.clone();
                    rebased.extend_from_slice(&s.from[was.len()..]);
                    places.push(rebased);
                }
            }
            let fits = |disk: &dyn StashDisk, place: &[String]| {
                disk.kind(place).is_none()
                    && (1..place.len()).all(|d| disk.kind(&place[..d]) == Some(EntryKind::Dir))
            };
            match places.into_iter().find(|p| fits(disk, p)) {
                Some(place) if disk.rename(&slot(s), &place).is_ok() => placed.push(Recovered {
                    id: s.id,
                    place,
                    at_destination: false,
                }),
                _ => left.push(s),
            }
        }
        if left.is_empty() || left.len() == before {
            break;
        }
    }
    (placed, left.iter().map(|s| s.id).collect())
}

/// The synced row for an entry both sides have: per attribute, what they agree on, or
/// what it was. `None` if the entry was never synced and the sides do not fully agree.
fn agreed(
    old: Option<&SyncedNode>,
    d: &Node,
    s: &Node,
    rev: u64,
    fingerprint: Option<Fingerprint>,
) -> Option<SyncedNode> {
    let same_data_now = same_data(&d.content, &s.content);
    let same_exec_now = d.content.as_ref().map(|c| c.exec) == s.content.as_ref().map(|c| c.exec);
    let everything = d.same_place(s) && same_data_now && same_exec_now;
    let base = match old {
        Some(old) => &old.node,
        None if everything => s,
        None => return None,
    };
    let mut node = s.clone();
    if !d.same_place(s) {
        node.parent = base.parent;
        node.name = base.name.clone();
    }
    if let (Some(content), Some(base_content)) = (node.content.as_mut(), base.content.as_ref()) {
        if !same_data_now {
            content.size = base_content.size;
            content.chunks = base_content.chunks.clone();
            node.mtime_ns = base.mtime_ns;
        }
        if !same_exec_now {
            content.exec = base_content.exec;
        }
    }
    // The fingerprint stands for the data the row records: the one the disk's data was read
    // or written with, if the row records that data, else the one recorded with it. Either
    // way the item is known by its inode.
    let current = fingerprint;
    let fingerprint = if node.is_dir() || same_data(&d.content, &node.content) {
        current
    } else {
        old.and_then(|o| o.fingerprint)
    };
    let pending_inode = current.filter(|c| Some(*c) != fingerprint).map(|c| c.inode);
    Some(SyncedNode {
        node,
        rev,
        fingerprint,
        pending_inode,
    })
}

// ---- Server order ---------------------------------------------------------------------------

/// The server's tree while steps are ordered: what each next step will find.
struct ServerSim {
    nodes: HashMap<EntryId, Node>,
    names: HashMap<(EntryId, String), EntryId>,
    children: HashMap<EntryId, usize>,
}

enum Blocked {
    Parent,
    Name(EntryId),
    Cycle,
}

impl ServerSim {
    fn new(remote: &HashMap<EntryId, RemoteNode>) -> ServerSim {
        let mut sim = ServerSim {
            nodes: HashMap::new(),
            names: HashMap::new(),
            children: HashMap::new(),
        };
        for r in remote.values() {
            sim.place(r.node.clone());
        }
        sim
    }

    fn is_folder(&self, id: EntryId) -> bool {
        id == EntryId::ROOT || self.nodes.get(&id).is_some_and(Node::is_dir)
    }

    /// Whether `id` is `ancestor` or inside it.
    fn inside(&self, mut id: EntryId, ancestor: EntryId) -> bool {
        for _ in 0..10_000 {
            if id == ancestor {
                return true;
            }
            match self.nodes.get(&id) {
                Some(node) => id = node.parent,
                None => return false,
            }
        }
        true
    }

    fn check(&self, id: EntryId, parent: EntryId, name: &str) -> Result<(), Blocked> {
        if !self.is_folder(parent) {
            return Err(Blocked::Parent);
        }
        if parent != EntryId::ROOT && self.inside(parent, id) {
            return Err(Blocked::Cycle);
        }
        match self.names.get(&(parent, normalize(name))) {
            Some(occupant) if *occupant != id => Err(Blocked::Name(*occupant)),
            _ => Ok(()),
        }
    }

    fn remove(&mut self, id: EntryId) -> Option<Node> {
        let node = self.nodes.remove(&id)?;
        self.names.remove(&(node.parent, normalize(&node.name)));
        if let Some(count) = self.children.get_mut(&node.parent) {
            *count -= 1;
        }
        Some(node)
    }

    fn place(&mut self, node: Node) {
        self.remove(node.id);
        self.names
            .insert((node.parent, normalize(&node.name)), node.id);
        *self.children.entry(node.parent).or_default() += 1;
        self.nodes.insert(node.id, node);
    }

    fn has_children(&self, id: EntryId) -> bool {
        self.children.get(&id).is_some_and(|c| *c > 0)
    }

    /// Moves `id` to a temporary name, in its folder if it can, else at the top.
    fn park(&mut self, id: EntryId, steps: &mut Vec<ServerStep>) -> bool {
        let Some(current) = self.nodes.get(&id).cloned() else {
            return false;
        };
        let name = temp_name(id);
        for parent in [current.parent, EntryId::ROOT] {
            if current.parent == parent && current.name == name {
                continue;
            }
            if self.check(id, parent, &name).is_ok() {
                let mut node = current.clone();
                node.parent = parent;
                node.name = name;
                self.place(node.clone());
                steps.push(ServerStep {
                    kind: StepKind::Move,
                    node,
                });
                return true;
            }
        }
        false
    }
}

/// The server steps, in an order where each one's preconditions hold when it runs:
/// content first, then folders before their contents and contents deleted before their
/// folders, with temporary names for moves that would collide or loop.
pub fn order_server(
    target: &BTreeMap<EntryId, Node>,
    remote: &HashMap<EntryId, RemoteNode>,
) -> Vec<ServerStep> {
    let mut sim = ServerSim::new(remote);
    let mut steps = Vec::new();
    for (id, t) in target {
        if let Some(r) = remote.get(id)
            && !t.is_dir()
            && r.node.content != t.content
        {
            let mut node = sim.nodes[id].clone();
            node.content = t.content.clone();
            node.mtime_ns = t.mtime_ns;
            sim.place(node.clone());
            steps.push(ServerStep {
                kind: StepKind::Update,
                node,
            });
        }
    }
    let mut places: Vec<EntryId> = target
        .iter()
        .filter(|(id, t)| {
            remote
                .get(id)
                .is_none_or(|r| !r.node.same_position_exact(t))
        })
        .map(|(id, _)| *id)
        .collect();
    let mut deletes: Vec<EntryId> = remote
        .keys()
        .filter(|id| !target.contains_key(id))
        .copied()
        .collect();
    deletes.sort();

    let limit = 4 * (target.len() + remote.len()) + 16;
    for _ in 0..limit {
        if places.is_empty() && deletes.is_empty() {
            break;
        }
        let mut progressed = false;
        places.retain(|id| {
            let t = &target[id];
            if sim.check(*id, t.parent, &t.name).is_err() {
                return true;
            }
            let kind = if sim.nodes.contains_key(id) {
                StepKind::Move
            } else {
                StepKind::Create
            };
            sim.place(t.clone());
            steps.push(ServerStep {
                kind,
                node: t.clone(),
            });
            progressed = true;
            false
        });
        deletes.retain(|id| {
            if sim.has_children(*id) {
                return true;
            }
            let node = sim.remove(*id).expect("pending deletes exist");
            steps.push(ServerStep {
                kind: StepKind::Delete,
                node,
            });
            progressed = true;
            false
        });
        if progressed {
            continue;
        }
        // Stuck: move whatever is in the way aside.
        let mut unstuck = false;
        for id in &places {
            let t = &target[id];
            unstuck = match sim.check(*id, t.parent, &t.name) {
                Err(Blocked::Name(occupant)) => sim.park(occupant, &mut steps),
                Err(Blocked::Cycle) => sim.park(t.parent, &mut steps),
                _ => false,
            };
            if unstuck {
                break;
            }
        }
        if !unstuck {
            break;
        }
    }
    steps
}

// ---- Disk order -----------------------------------------------------------------------------

/// Where an item on disk is while steps are ordered.
enum Location {
    At(EntryId, String),
    Stashed(String),
}

struct DiskSim {
    at: HashMap<EntryId, Location>,
}

impl DiskSim {
    fn path(&self, id: EntryId) -> Vec<String> {
        let mut parts = Vec::new();
        let mut current = id;
        for _ in 0..10_000 {
            if current == EntryId::ROOT {
                break;
            }
            match self.at.get(&current) {
                Some(Location::At(parent, name)) => {
                    parts.push(name.clone());
                    current = *parent;
                }
                Some(Location::Stashed(name)) => {
                    parts.push(name.clone());
                    parts.extend(stash_slot(current).into_iter().rev());
                    break;
                }
                None => break,
            }
        }
        parts.reverse();
        parts
    }
}

/// The disk steps: whole subtrees that go are deleted first, deepest first; then everything
/// that moves is stashed; then folders that held something that moved out are deleted;
/// then folders, files and stashed items are put in place, parents first. Then,
/// separately, content is replaced.
pub fn order_disk(
    target: &BTreeMap<EntryId, Node>,
    local: &LocalTree,
) -> (Vec<DiskStep>, Vec<DiskStep>) {
    let mut sim = DiskSim {
        at: local
            .iter()
            .map(|(id, v)| (*id, Location::At(v.node.parent, v.node.name.clone())))
            .collect(),
    };
    let mut steps = Vec::new();
    let mut local_ids: Vec<EntryId> = local.keys().copied().collect();
    local_ids.sort();

    let movers: HashSet<EntryId> = local_ids
        .iter()
        .filter(|id| {
            target
                .get(id)
                .is_some_and(|t| !local[id].node.same_place(t))
        })
        .copied()
        .collect();
    // Deletions of whole subtrees go first, deepest first, before anything moves: a folder
    // stashed with something inside still to be deleted would otherwise carry it along.
    let mut holds_kept: HashSet<EntryId> = HashSet::new();
    for id in local.keys().filter(|id| target.contains_key(id)) {
        let mut current = local[id].node.parent;
        while current != EntryId::ROOT && holds_kept.insert(current) {
            current = local.get(&current).map_or(EntryId::ROOT, |v| v.node.parent);
        }
    }
    let delete_step = |id: EntryId, path: Vec<String>| {
        let view = &local[&id];
        DiskStep::Delete {
            id,
            path,
            kind: view.node.kind,
            fingerprint: view.fingerprint,
        }
    };
    let mut early: Vec<(Vec<String>, EntryId)> = local_ids
        .iter()
        .filter(|id| !target.contains_key(id) && !holds_kept.contains(id))
        .map(|id| (sim.path(*id), *id))
        .collect();
    early.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
    let early_steps: Vec<DiskStep> = early
        .into_iter()
        .map(|(path, id)| delete_step(id, path))
        .collect();

    // Deepest first, so each is taken from a real folder rather than from another stash.
    let mut stashes: Vec<(EntryId, Vec<String>)> = local_ids
        .iter()
        .filter(|id| movers.contains(id))
        .map(|id| (*id, sim.path(*id)))
        .collect();
    stashes.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    for (id, _) in &stashes {
        sim.at
            .insert(*id, Location::Stashed(local[id].node.name.clone()));
    }

    // Then the folders that held something that moved out.
    let mut deletes: Vec<(Vec<String>, EntryId)> = local_ids
        .iter()
        .filter(|id| !target.contains_key(id) && holds_kept.contains(id))
        .map(|id| (sim.path(*id), *id))
        .collect();
    deletes.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
    for (path, id) in deletes {
        steps.push(delete_step(id, path));
    }

    // Parents first. Paths are built from the disk's own spelling of the folders that stay
    // put, which may differ from the server's in Unicode form.
    let mut placed: HashMap<EntryId, Vec<String>> = HashMap::new();
    let depth = paths(target);
    let mut placements: Vec<(usize, EntryId)> = target
        .keys()
        .filter(|id| !local.contains_key(id) || movers.contains(id))
        .filter_map(|id| depth.get(id).map(|p| (p.len(), *id)))
        .collect();
    placements.sort();
    for (_, id) in placements {
        let t = &target[&id];
        let mut to = sim.path(t.parent);
        to.push(t.name.clone());
        placed.insert(id, to.clone());
        steps.push(match local.get(&id) {
            Some(view) => DiskStep::Unstash {
                id,
                name: view.node.name.clone(),
                to,
            },
            None => DiskStep::Create { id, to },
        });
        sim.at.insert(id, Location::At(t.parent, t.name.clone()));
    }

    let stash_steps = stashes.into_iter().map(|(id, from)| {
        let to = placed.get(&id).cloned().unwrap_or_else(|| from.clone());
        let mut new_folders = 0;
        let mut parent = target.get(&id).map_or(EntryId::ROOT, |t| t.parent);
        while parent != EntryId::ROOT && !local.contains_key(&parent) {
            new_folders += 1;
            parent = target.get(&parent).map_or(EntryId::ROOT, |t| t.parent);
        }
        DiskStep::Stash {
            id,
            from,
            to,
            new_folders,
        }
    });
    steps.splice(0..0, early_steps.into_iter().chain(stash_steps));

    let mut downloads = Vec::new();
    for id in &local_ids {
        let Some(t) = target.get(id) else { continue };
        let view = &local[id];
        if let (Some(have), Some(want)) = (&view.node.content, &t.content) {
            if have.chunks != want.chunks {
                downloads.push(DiskStep::Download {
                    id: *id,
                    path: sim.path(*id),
                    fingerprint: view.fingerprint,
                });
            } else if have.exec != want.exec {
                downloads.push(DiskStep::SetExec {
                    id: *id,
                    path: sim.path(*id),
                    exec: want.exec,
                });
            }
        }
    }
    (steps, downloads)
}

// ---- The deletion guard rails ---------------------------------------------------------------

/// A plan deleting more than this many entries needs confirmation...
pub const MAX_QUIET_DELETES: usize = 25;
/// ...as does one deleting at least this many that are also more than a fifth of what
/// was synced.
pub const MIN_PROPORTIONAL_DELETES: usize = 5;

/// The entries the plan deletes on either side, as paths.
pub fn deletions(plan: &Plan, synced: &SyncedTree) -> Vec<String> {
    let disk = plan.disk.iter().filter_map(|s| match s {
        DiskStep::Delete { id, .. } => Some(*id),
        _ => None,
    });
    let server = plan.server.iter().filter_map(|s| match s.kind {
        StepKind::Delete => Some(s.node.id),
        _ => None,
    });
    let ids: HashSet<EntryId> = disk.chain(server).collect();
    let mut paths: Vec<String> = ids
        .iter()
        .map(|id| {
            synced_path(synced, *id)
                .map(|p| p.join("/"))
                .unwrap_or_else(|| id.to_hex())
        })
        .collect();
    paths.sort();
    paths
}

/// Whether deleting `deletions` entries out of `synced` needs confirmation.
pub fn needs_confirmation(deletions: usize, synced: usize) -> bool {
    deletions > MAX_QUIET_DELETES
        || (deletions >= MIN_PROPORTIONAL_DELETES && deletions * 5 > synced)
}

/// What the folder looked like before a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    Missing,
    Unreadable,
    Present { empty: bool, identity: (u64, u64) },
}

/// Refuses to sync a folder that is missing (after the first sync), unreadable, or empty
/// on what looks like another disk than last time, such as an unmounted drive. There is
/// no override: syncing any of them would delete everything on the server.
pub fn check_folder(
    state: FolderState,
    synced: usize,
    recorded: Option<(u64, u64)>,
) -> Result<(), String> {
    match state {
        FolderState::Missing if synced == 0 && recorded.is_none() => Ok(()),
        FolderState::Missing => Err(
            "the synced folder is missing, so nothing was changed. If it was moved or is on a \
                                     drive that is not connected, put it back and sync again"
                .into(),
        ),
        FolderState::Unreadable => {
            Err("the synced folder cannot be read, so nothing was changed".into())
        }
        FolderState::Present {
            empty: true,
            identity,
        } if synced > 0 && recorded.is_some_and(|r| r != identity) => Err(
            "the synced folder is empty and is not the folder synced last time (is a drive not \
                 connected?), so nothing was changed"
                .into(),
        ),
        FolderState::Present { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests;
