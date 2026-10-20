//! Planner tests: identity matching, one test per row of the decision table, conflicted
//! copy names, the guard rails, and randomized histories. Plans are carried out on model
//! disks and servers that refuse what the real ones refuse; both must reach the target,
//! and planning again from there must find nothing to do.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use klenba_core::ChunkId;
use klenba_core::envelope::OVERHEAD;
use klenba_core::naming;
use klenba_core::types::ChunkRef;
use unicode_normalization::UnicodeNormalization;

use super::*;
use crate::sync::model::SyncedNode;

const ROOT: EntryId = EntryId::ROOT;
const DEVICE: &str = "laptop";
const DATE: &str = "2026-09-29";

fn id(n: u32) -> EntryId {
    let mut bytes = [0xee; 16];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    EntryId::from_bytes(bytes)
}

fn content(tag: u32) -> Content {
    let mut bytes = [0u8; 32];
    bytes[..4].copy_from_slice(&tag.to_be_bytes());
    Content {
        size: 100,
        exec: false,
        chunks: vec![ChunkRef {
            id: ChunkId::from_bytes(bytes),
            encrypted_len: (100 + OVERHEAD) as u32,
        }],
    }
}

fn tag(c: &Content) -> u32 {
    u32::from_be_bytes(c.chunks[0].id.as_bytes()[..4].try_into().unwrap())
}

fn node(id: EntryId, parent: EntryId, name: &str, content: Option<Content>) -> Node {
    Node {
        id,
        parent,
        name: name.into(),
        kind: if content.is_some() {
            EntryKind::File
        } else {
            EntryKind::Dir
        },
        mtime_ns: 1,
        content,
    }
}

fn copy_name(name: &str) -> String {
    conflicted_copy_name(name, false, DEVICE, DATE, 1)
}

/// Every entry below `root` (and `root`) in a tree given as (id, parent) pairs.
fn below(pairs: &[(EntryId, EntryId)], root: EntryId) -> Vec<EntryId> {
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let current = found[i];
        found.extend(pairs.iter().filter(|(_, p)| *p == current).map(|(c, _)| *c));
        i += 1;
    }
    found
}

// ---- The world before a run -----------------------------------------------------------------

#[derive(Clone, Default)]
struct World {
    synced: SyncedTree,
    local: LocalTree,
    remote: RemoteTree,
    held: HashSet<EntryId>,
    inodes: u64,
}

impl World {
    fn inode(&mut self) -> u64 {
        self.inodes += 1;
        self.inodes
    }

    /// An entry both sides have and agree on.
    fn both(&mut self, n: Node) -> &mut Self {
        let fingerprint = Fingerprint {
            size: n.content.as_ref().map_or(0, |c| c.size),
            mtime_ns: 1,
            inode: self.inode(),
        };
        self.synced.insert(
            n.id,
            SyncedNode {
                node: n.clone(),
                rev: 1,
                fingerprint: Some(fingerprint),
                pending_inode: None,
            },
        );
        self.local.insert(
            n.id,
            LocalView {
                node: n.clone(),
                fingerprint,
                by_path_only: false,
            },
        );
        self.remote
            .live
            .insert(n.id, RemoteNode { node: n, rev: 1 });
        self
    }

    fn dir(&mut self, i: EntryId, parent: EntryId, name: &str) -> &mut Self {
        self.both(node(i, parent, name, None))
    }

    fn file(&mut self, i: EntryId, parent: EntryId, name: &str, t: u32) -> &mut Self {
        self.both(node(i, parent, name, Some(content(t))))
    }

    fn nodes(&self, local: bool) -> Vec<Node> {
        let mut nodes: Vec<Node> = if local {
            self.local.values().map(|v| v.node.clone()).collect()
        } else {
            self.remote.live.values().map(|r| r.node.clone()).collect()
        };
        nodes.sort_by_key(|n| n.id);
        nodes
    }

    /// Whether `name` is free in `parent`: exactly on this computer (Linux), in normalized
    /// form on the server.
    fn free(&self, local: bool, parent: EntryId, name: &str, except: Option<EntryId>) -> bool {
        !self.nodes(local).iter().any(|n| {
            Some(n.id) != except
                && n.parent == parent
                && if local {
                    n.name == name
                } else {
                    normalize(&n.name) == normalize(name)
                }
        })
    }

    /// Adds or changes an entry on one side, as that side records a change.
    fn put(&mut self, local: bool, n: Node) -> &mut Self {
        if local {
            let inode = self.inode();
            match self.local.get_mut(&n.id) {
                Some(view) => {
                    if view.node.content != n.content {
                        view.fingerprint.mtime_ns += 1;
                    }
                    view.node = n;
                }
                None => {
                    let fingerprint = Fingerprint {
                        size: n.content.as_ref().map_or(0, |c| c.size),
                        mtime_ns: 1,
                        inode,
                    };
                    self.local.insert(
                        n.id,
                        LocalView {
                            node: n,
                            fingerprint,
                            by_path_only: false,
                        },
                    );
                }
            }
        } else {
            let rev = self.remote.live.get(&n.id).map_or(1, |r| r.rev + 1);
            self.remote.live.insert(n.id, RemoteNode { node: n, rev });
        }
        self
    }

    fn delete(&mut self, local: bool, i: EntryId) -> &mut Self {
        let pairs: Vec<(EntryId, EntryId)> =
            self.nodes(local).iter().map(|n| (n.id, n.parent)).collect();
        for d in below(&pairs, i) {
            if local {
                self.local.remove(&d);
            } else if self.remote.live.remove(&d).is_some() {
                self.remote.deleted.insert(d);
            }
        }
        self
    }

    fn get(&self, local: bool, i: EntryId) -> Node {
        if local {
            self.local[&i].node.clone()
        } else {
            self.remote.live[&i].node.clone()
        }
    }

    fn edit(&mut self, local: bool, i: EntryId, t: u32) -> &mut Self {
        let mut n = self.get(local, i);
        let exec = n.content.as_ref().unwrap().exec;
        n.content = Some(Content { exec, ..content(t) });
        self.put(local, n)
    }

    fn rename(&mut self, local: bool, i: EntryId, parent: EntryId, name: &str) -> &mut Self {
        let mut n = self.get(local, i);
        n.parent = parent;
        n.name = name.into();
        self.put(local, n)
    }

    fn plan(&self) -> Plan {
        let mut n = 90_000;
        super::plan(
            PlanInput {
                local: self.local.clone(),
                synced: &self.synced,
                remote: &self.remote,
                device: DEVICE,
                date: DATE,
                held: self.held.clone(),
            },
            &mut || {
                n += 1;
                id(n)
            },
        )
        .expect("a plan")
    }

    /// Plans, carries the plan out on the models, checks they converge, and returns the
    /// plan and the tree both sides end with.
    fn sync(&self) -> (Plan, Tree) {
        let plan = self.plan();
        let mut disk = disk_of(&self.local);
        let mut server = Server::of(&self.remote);
        let tree = converge(&plan, &mut disk, &mut server, &mut 1_000_000);
        (plan, tree)
    }
}

// ---- Models of the disk and the server ------------------------------------------------------

/// Path (NFC, joined with `/`) to content tag, `None` for folders.
type Tree = BTreeMap<String, Option<u32>>;

fn tree(entries: &[(&str, Option<u32>)]) -> Tree {
    entries
        .iter()
        .map(|(p, t)| (p.nfc().collect(), *t))
        .collect()
}

type State = BTreeMap<Vec<String>, (EntryKind, Option<Content>)>;

fn nfc_path(path: &[String]) -> Vec<String> {
    path.iter().map(|p| p.nfc().collect()).collect()
}

fn tree_of(state: &State) -> Tree {
    state
        .iter()
        .map(|(p, (_, c))| (p.join("/"), c.as_ref().map(tag)))
        .collect()
}

fn target_state(target: &BTreeMap<EntryId, Node>) -> State {
    paths(target)
        .into_iter()
        .map(|(i, p)| (nfc_path(&p), (target[&i].kind, target[&i].content.clone())))
        .collect()
}

#[derive(Debug, Clone)]
struct Item {
    kind: EntryKind,
    content: Option<Content>,
    inode: u64,
    mtime_ns: i64,
}

type Disk = BTreeMap<Vec<String>, Item>;

fn disk_of(local: &LocalTree) -> Disk {
    local
        .values()
        .map(|v| {
            let path = path_of(v.node.id, |e| {
                local.get(&e).map(|v| (v.node.parent, v.node.name.clone()))
            })
            .unwrap();
            let item = Item {
                kind: v.node.kind,
                content: v.node.content.clone(),
                inode: v.fingerprint.inode,
                mtime_ns: v.fingerprint.mtime_ns,
            };
            (path, item)
        })
        .collect()
}

fn disk_state(disk: &Disk) -> State {
    disk.iter()
        .filter(|(p, _)| p[0] != WORK_DIR)
        .map(|(p, item)| (nfc_path(p), (item.kind, item.content.clone())))
        .collect()
}

fn items_of(disk: &Disk) -> (Vec<LocalItem>, HashMap<Vec<String>, Content>) {
    let visible = disk.iter().filter(|(p, _)| p[0] != WORK_DIR);
    let items = visible
        .clone()
        .map(|(path, item)| LocalItem {
            path: path.clone(),
            kind: item.kind,
            fingerprint: Fingerprint {
                size: item.content.as_ref().map_or(0, |c| c.size),
                mtime_ns: item.mtime_ns,
                inode: item.inode,
            },
            exec: item.content.as_ref().is_some_and(|c| c.exec),
        })
        .collect();
    let contents = visible
        .filter_map(|(p, item)| item.content.clone().map(|c| (p.clone(), c)))
        .collect();
    (items, contents)
}

/// Matches a disk to the synced tree and reads what matching asks for.
fn scan(disk: &Disk, synced: &SyncedTree, ids: &mut u32) -> LocalTree {
    let (items, contents) = items_of(disk);
    let mut matched = match_local(&items, synced, &mut || {
        *ids += 1;
        id(*ids)
    });
    for (i, path) in &matched.needs_content {
        matched.local.get_mut(i).unwrap().node.content = Some(contents[path].clone());
    }
    matched.local
}

fn move_tree(disk: &mut Disk, from: &[String], to: &[String]) {
    let moving: Vec<Vec<String>> = disk
        .keys()
        .filter(|p| p.starts_with(from))
        .cloned()
        .collect();
    for old in moving {
        let item = disk.remove(&old).unwrap();
        let mut new = to.to_vec();
        new.extend_from_slice(&old[from.len()..]);
        disk.insert(new, item);
    }
}

/// A new item may go to `to` only into an existing folder, and only if no item there has
/// the same normalized name, as on a case-insensitive disk.
fn assert_free(disk: &Disk, to: &[String]) {
    let parent = &to[..to.len() - 1];
    if !parent.is_empty() {
        assert!(
            disk.get(parent).is_some_and(|i| i.kind == EntryKind::Dir),
            "{to:?}: no folder to put it in"
        );
    }
    let key = normalize(to.last().unwrap());
    assert!(
        !disk.keys().any(|p| p.len() == to.len()
            && p[..p.len() - 1] == *parent
            && normalize(p.last().unwrap()) == key),
        "{to:?}: the name is taken"
    );
    assert!(
        naming::validate(to.last().unwrap()).is_ok(),
        "{to:?}: not a valid name"
    );
}

fn apply_disk(
    disk: &mut Disk,
    steps: &[DiskStep],
    target: &BTreeMap<EntryId, Node>,
    inodes: &mut u64,
) {
    for step in steps {
        match step {
            DiskStep::Stash { id, from, .. } => {
                assert!(disk.contains_key(from), "stash {from:?}: not there");
                let mut to = stash_slot(*id);
                to.push(from.last().unwrap().clone());
                move_tree(disk, from, &to);
            }
            DiskStep::Delete { path, kind, .. } => {
                assert_eq!(
                    disk.get(path).map(|i| i.kind),
                    Some(*kind),
                    "delete {path:?}: not there"
                );
                assert!(
                    !disk
                        .keys()
                        .any(|p| p.len() > path.len() && p.starts_with(path)),
                    "delete {path:?}: not empty"
                );
                disk.remove(path);
            }
            DiskStep::Unstash { id, name, to } => {
                let mut from = stash_slot(*id);
                from.push(name.clone());
                assert!(disk.contains_key(&from), "unstash {from:?}: not there");
                assert_free(disk, to);
                move_tree(disk, &from, to);
            }
            DiskStep::Create { id, to } => {
                assert_free(disk, to);
                *inodes += 1;
                let t = &target[id];
                disk.insert(
                    to.clone(),
                    Item {
                        kind: t.kind,
                        content: t.content.clone(),
                        inode: *inodes,
                        mtime_ns: t.mtime_ns,
                    },
                );
            }
            DiskStep::Download { id, path, .. } => {
                let item = disk
                    .get_mut(path)
                    .unwrap_or_else(|| panic!("download {path:?}: not there"));
                assert_eq!(item.kind, EntryKind::File);
                *inodes += 1;
                item.content = target[id].content.clone();
                item.inode = *inodes;
                item.mtime_ns = target[id].mtime_ns;
            }
            DiskStep::SetExec { path, exec, .. } => {
                let item = disk
                    .get_mut(path)
                    .unwrap_or_else(|| panic!("chmod {path:?}: not there"));
                item.content.as_mut().unwrap().exec = *exec;
            }
        }
    }
}

/// The model disk as stash recovery sees it: what the real one allows (Linux names
/// differ by case).
struct ModelDisk<'a> {
    disk: &'a mut Disk,
    inodes: &'a mut u64,
}

impl StashDisk for ModelDisk<'_> {
    fn kind(&self, path: &[String]) -> Option<EntryKind> {
        self.disk.get(path).map(|i| i.kind)
    }

    fn is_empty_folder(&self, path: &[String]) -> bool {
        !self
            .disk
            .keys()
            .any(|p| p.len() > path.len() && p.starts_with(path))
    }

    fn make_folder(&mut self, path: &[String]) -> Result<(), String> {
        let parent = &path[..path.len() - 1];
        if self.disk.contains_key(path)
            || !(parent.is_empty() || self.kind(parent) == Some(EntryKind::Dir))
        {
            return Err("cannot".into());
        }
        *self.inodes += 1;
        self.disk.insert(
            path.to_vec(),
            Item {
                kind: EntryKind::Dir,
                content: None,
                inode: *self.inodes,
                mtime_ns: 1,
            },
        );
        Ok(())
    }

    fn remove_folder(&mut self, path: &[String]) -> Result<(), String> {
        if !self.is_empty_folder(path) {
            return Err("not empty".into());
        }
        self.disk.remove(path);
        Ok(())
    }

    fn rename(&mut self, from: &[String], to: &[String]) -> Result<(), String> {
        let parent = &to[..to.len() - 1];
        if self.disk.contains_key(to)
            || !self.disk.contains_key(from)
            || !(parent.is_empty() || self.kind(parent) == Some(EntryKind::Dir))
            || to.starts_with(from)
        {
            return Err("cannot".into());
        }
        move_tree(self.disk, from, to);
        Ok(())
    }
}

/// The server's rules for each operation, as `klenba-server` enforces them.
#[derive(Clone)]
struct Server {
    live: HashMap<EntryId, RemoteNode>,
    gone: HashSet<EntryId>,
}

impl Server {
    fn of(remote: &RemoteTree) -> Server {
        Server {
            live: remote.live.clone(),
            gone: remote.deleted.clone(),
        }
    }

    fn remote(&self) -> RemoteTree {
        RemoteTree {
            live: self.live.clone(),
            deleted: self.gone.clone(),
            unreadable: HashSet::new(),
        }
    }

    fn check_place(&self, n: &Node) {
        assert!(
            n.parent == ROOT || self.live.get(&n.parent).is_some_and(|p| p.node.is_dir()),
            "{}: parent_missing",
            n.name
        );
        let mut current = n.parent;
        while current != ROOT {
            assert_ne!(current, n.id, "{}: cycle", n.name);
            current = self.live[&current].node.parent;
        }
        assert!(
            !self.live.values().any(|o| o.node.id != n.id
                && o.node.parent == n.parent
                && normalize(&o.node.name) == normalize(&n.name)),
            "{}: name_taken",
            n.name
        );
        assert!(
            naming::validate(&n.name).is_ok(),
            "{}: not a valid name",
            n.name
        );
    }

    fn apply(&mut self, steps: &[ServerStep]) {
        for step in steps {
            let n = &step.node;
            match step.kind {
                StepKind::Create => {
                    assert!(
                        !self.live.contains_key(&n.id) && !self.gone.contains(&n.id),
                        "{}: exists",
                        n.name
                    );
                    self.check_place(n);
                    self.live.insert(
                        n.id,
                        RemoteNode {
                            node: n.clone(),
                            rev: 1,
                        },
                    );
                }
                StepKind::Update => {
                    let current = self.live.get_mut(&n.id).expect("update: not_found");
                    assert!(
                        current.node.same_position_exact(n),
                        "{}: an update does not move",
                        n.name
                    );
                    assert_eq!(current.node.kind, n.kind);
                    current.node = n.clone();
                    current.rev += 1;
                }
                StepKind::Move => {
                    let current = self.live.get(&n.id).expect("move: not_found");
                    assert_eq!(
                        current.node.content, n.content,
                        "{}: a move does not change content",
                        n.name
                    );
                    self.check_place(n);
                    let rev = current.rev + 1;
                    self.live.insert(
                        n.id,
                        RemoteNode {
                            node: n.clone(),
                            rev,
                        },
                    );
                }
                StepKind::Delete => {
                    assert!(self.live.contains_key(&n.id), "delete: not_found");
                    assert!(
                        !self.live.values().any(|c| c.node.parent == n.id),
                        "{}: not_empty",
                        n.name
                    );
                    self.live.remove(&n.id);
                    self.gone.insert(n.id);
                }
            }
        }
    }

    fn state(&self) -> State {
        let target: BTreeMap<EntryId, Node> = self
            .live
            .iter()
            .map(|(i, r)| (*i, r.node.clone()))
            .collect();
        target_state(&target)
    }
}

/// Carries a plan out on both models and checks that both reach the target, and that
/// planning again from there (with the target recorded as synced) finds nothing to do.
fn converge(plan: &Plan, disk: &mut Disk, server: &mut Server, inodes: &mut u64) -> Tree {
    apply_disk(disk, &plan.disk, &plan.target, inodes);
    server.apply(&plan.server);
    apply_disk(disk, &plan.downloads, &plan.target, inodes);
    let want = target_state(&plan.target);
    assert_eq!(disk_state(disk), want, "the disk did not reach the target");
    if server.state() != want {
        eprintln!(
            "target {:#?}\nserver steps {:?}\nremote {:?}",
            plan.target
                .values()
                .map(|n| (n.id, n.parent, &n.name, n.kind))
                .collect::<Vec<_>>(),
            server_steps(plan),
            plan.remote
                .values()
                .map(|r| (r.node.id, r.node.parent, &r.node.name))
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(server.state(), want, "the server did not reach the target");

    let by_path: HashMap<Vec<String>, &Item> = disk.iter().map(|(p, i)| (nfc_path(p), i)).collect();
    let target_paths = paths(&plan.target);
    let synced: SyncedTree = plan
        .target
        .iter()
        .map(|(i, n)| {
            let item = by_path[&nfc_path(&target_paths[i])];
            let fingerprint = Fingerprint {
                size: n.content.as_ref().map_or(0, |c| c.size),
                mtime_ns: item.mtime_ns,
                inode: item.inode,
            };
            let row = SyncedNode {
                node: n.clone(),
                rev: server.live[i].rev,
                fingerprint: Some(fingerprint),
                pending_inode: None,
            };
            (*i, row)
        })
        .collect();
    let local = scan(disk, &synced, &mut 80_000);
    let remote = server.remote();
    let mut n = 85_000;
    let again = super::plan(
        PlanInput {
            local,
            synced: &synced,
            remote: &remote,
            device: DEVICE,
            date: DATE,
            held: HashSet::new(),
        },
        &mut || {
            n += 1;
            id(n)
        },
    )
    .expect("a plan");
    assert!(
        again.is_empty() && again.conflicts.is_empty() && again.forget.is_empty(),
        "planning again found more to do: {:?} {:?}",
        again.disk,
        again.server
    );
    tree_of(&want)
}

fn server_steps(plan: &Plan) -> Vec<(StepKind, String)> {
    plan.server
        .iter()
        .map(|s| (s.kind, s.node.name.clone()))
        .collect()
}

fn disk_steps(plan: &Plan) -> Vec<String> {
    plan.disk
        .iter()
        .chain(&plan.downloads)
        .map(|s| match s {
            DiskStep::Stash { from, .. } => format!("stash {}", from.join("/")),
            DiskStep::Delete { path, .. } => format!("delete {}", path.join("/")),
            DiskStep::Unstash { to, .. } => format!("unstash {}", to.join("/")),
            DiskStep::Create { to, .. } => format!("create {}", to.join("/")),
            DiskStep::Download { path, .. } => format!("download {}", path.join("/")),
            DiskStep::SetExec { path, exec, .. } => format!("chmod {} {exec}", path.join("/")),
        })
        .collect()
}

use StepKind::{Create, Delete, Move, Update};

// ---- 3.1 Identity ---------------------------------------------------------------------------

fn item(path: &str, kind: EntryKind, inode: u64, mtime_ns: i64) -> LocalItem {
    LocalItem {
        path: path.split('/').map(str::to_owned).collect(),
        kind,
        fingerprint: Fingerprint {
            size: if kind == EntryKind::File { 100 } else { 0 },
            mtime_ns,
            inode,
        },
        exec: false,
    }
}

#[test]
fn items_are_matched_by_path_then_by_inode() {
    let mut w = World::default();
    let (docs, a, b, cafe) = (id(1), id(2), id(3), id(4));
    w.dir(docs, ROOT, "docs")
        .file(a, docs, "a.txt", 1)
        .file(b, ROOT, "b.txt", 2)
        .file(cafe, ROOT, "café.txt", 3);
    let inode = |i: EntryId| w.synced[&i].fingerprint.unwrap().inode;
    use EntryKind::{Dir, File};
    let items = vec![
        item("b.txt", File, 99, 1), // replaced in place: same entry
        item("cafe\u{301}.txt", File, inode(cafe), 1), // decomposed by macOS
        item("docs", Dir, inode(docs), 1),
        item("new.txt", File, inode(b), 7), // b's old inode, reused
        item("notes", Dir, 50, 1),
        item("notes/a.txt", File, inode(a), 1), // moved to a new folder
    ];
    let mut n = 500;
    let matched = match_local(&items, &w.synced, &mut || {
        n += 1;
        id(n)
    });
    let by_name = |name: &str| {
        *matched
            .local
            .iter()
            .find(|(_, v)| v.node.name == name)
            .unwrap()
            .0
    };
    assert_eq!(by_name("b.txt"), b);
    assert_eq!(by_name("cafe\u{301}.txt"), cafe);
    assert_eq!(by_name("docs"), docs);
    assert_eq!(by_name("a.txt"), a, "moved: matched by inode");
    assert_eq!(matched.local[&a].node.parent, by_name("notes"));
    assert!(
        !w.synced.contains_key(&by_name("new.txt")),
        "the inode's own entry is still at its path"
    );
    let read: BTreeSet<EntryId> = matched.needs_content.iter().map(|(i, _)| *i).collect();
    assert_eq!(
        read,
        BTreeSet::from([b, by_name("new.txt")]),
        "unchanged files are not read"
    );

    // The decomposed name is the same entry and nothing is uploaded for it.
    let mut local = matched.local.clone();
    local.get_mut(&b).unwrap().node.content = Some(content(2));
    local.get_mut(&by_name("new.txt")).unwrap().node.content = Some(content(9));
    w.local = local;
    let (plan, _) = w.sync();
    assert_eq!(
        server_steps(&plan),
        vec![
            (Create, "new.txt".into()),
            (Create, "notes".into()),
            (Move, "a.txt".into())
        ]
    );
    assert!(plan.disk.is_empty(), "{:?}", disk_steps(&plan));
}

#[test]
fn case_variants_on_disk_match_the_exact_spelling_first() {
    let mut w = World::default();
    w.file(id(1), ROOT, "a.txt", 1)
        .file(id(2), ROOT, "notes.txt", 2);
    let inode = |i: EntryId| w.synced[&i].fingerprint.unwrap().inode;
    let items = vec![
        item("A.txt", EntryKind::File, 70, 1),
        item("Notes.txt", EntryKind::File, inode(id(2)), 1),
        item("a.txt", EntryKind::File, inode(id(1)), 1),
    ];
    let mut n = 500;
    let matched = match_local(&items, &w.synced, &mut || {
        n += 1;
        id(n)
    });
    assert_eq!(matched.local[&id(1)].node.name, "a.txt");
    assert_eq!(
        matched.local[&id(2)].node.name,
        "Notes.txt",
        "a case-only rename is the same entry"
    );
    assert_eq!(matched.local.len(), 3);
}

// ---- 3.2 The decision table (design D6), one test per row ----------------------------------

fn base() -> World {
    let mut w = World::default();
    w.dir(id(1), ROOT, "docs")
        .file(id(2), id(1), "a.txt", 1)
        .file(id(3), id(1), "b.txt", 2)
        .file(id(4), id(1), "c.txt", 3);
    w
}

const DOCS_A_B_C: &[(&str, Option<u32>)] = &[
    ("docs", None),
    ("docs/a.txt", Some(1)),
    ("docs/b.txt", Some(2)),
    ("docs/c.txt", Some(3)),
];

#[test]
fn unchanged_on_both_sides_does_nothing() {
    let (plan, tree_after) = base().sync();
    assert!(plan.is_empty());
    assert_eq!(tree_after, tree(DOCS_A_B_C));
}

#[test]
fn local_edits_moves_and_deletions_are_uploaded() {
    let mut w = base();
    w.edit(true, id(2), 10)
        .rename(true, id(3), id(1), "b2.txt")
        .delete(true, id(4));
    let (plan, after) = w.sync();
    assert_eq!(
        server_steps(&plan),
        vec![
            (Update, "a.txt".into()),
            (Move, "b2.txt".into()),
            (Delete, "c.txt".into())
        ]
    );
    assert!(plan.disk.is_empty());
    assert_eq!(
        after,
        tree(&[
            ("docs", None),
            ("docs/a.txt", Some(10)),
            ("docs/b2.txt", Some(2))
        ])
    );
}

#[test]
fn remote_edits_moves_and_deletions_are_downloaded() {
    let mut w = base();
    w.edit(false, id(2), 10)
        .rename(false, id(3), id(1), "b2.txt")
        .delete(false, id(4));
    let (plan, after) = w.sync();
    assert!(plan.server.is_empty());
    assert_eq!(
        disk_steps(&plan),
        vec![
            "delete docs/c.txt",
            "stash docs/b.txt",
            "unstash docs/b2.txt",
            "download docs/a.txt"
        ]
    );
    assert_eq!(
        after,
        tree(&[
            ("docs", None),
            ("docs/a.txt", Some(10)),
            ("docs/b2.txt", Some(2))
        ])
    );
    assert_eq!(plan.forget, vec![id(4)]);
}

#[test]
fn both_edited_keeps_the_server_version_and_a_conflicted_copy() {
    let mut w = base();
    w.edit(true, id(2), 10).edit(false, id(2), 20);
    let (plan, after) = w.sync();
    let copy = format!("docs/{}", copy_name("a.txt"));
    assert_eq!(copy, "docs/a (conflicted copy, laptop 2026-09-29).txt");
    let mut want = tree(DOCS_A_B_C);
    want.insert("docs/a.txt".into(), Some(20));
    want.insert(copy, Some(10));
    assert_eq!(after, want);
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].kept, id(2));
    assert_eq!(server_steps(&plan), vec![(Create, copy_name("a.txt"))]);
}

#[test]
fn an_edit_here_wins_over_a_deletion_there() {
    let mut w = base();
    w.edit(true, id(2), 10).delete(false, id(3));
    let (plan, after) = w.sync();
    assert_eq!(
        after,
        tree(&[
            ("docs", None),
            ("docs/a.txt", Some(10)),
            ("docs/c.txt", Some(3))
        ]),
        "b was unchanged here, so its deletion applies"
    );

    // Edited here, deleted there: comes back as a new entry.
    let mut w = base();
    w.edit(true, id(2), 10).delete(false, id(1));
    let (plan2, after) = w.sync();
    assert_eq!(after, tree(&[("docs", None), ("docs/a.txt", Some(10))]));
    assert!(
        !plan2.target.contains_key(&id(1)) && !plan2.target.contains_key(&id(2)),
        "new entries"
    );
    assert_eq!(
        server_steps(&plan2),
        vec![(Create, "docs".into()), (Create, "a.txt".into())]
    );
    assert_eq!(
        disk_steps(&plan2),
        vec!["delete docs/b.txt", "delete docs/c.txt"]
    );
    let _ = plan;
}

#[test]
fn an_edit_there_wins_over_a_deletion_here() {
    let mut w = base();
    w.delete(true, id(2)).edit(false, id(2), 20);
    let (plan, after) = w.sync();
    assert_eq!(disk_steps(&plan), vec!["create docs/a.txt"]);
    assert!(plan.server.is_empty());
    assert_eq!(after.get("docs/a.txt"), Some(&Some(20)));

    // The folder was deleted here, and something new appeared in it there.
    let mut w = base();
    w.delete(true, id(1))
        .put(false, node(id(9), id(1), "new.txt", Some(content(30))));
    let (plan, after) = w.sync();
    assert_eq!(after, tree(&[("docs", None), ("docs/new.txt", Some(30))]));
    assert_eq!(
        disk_steps(&plan),
        vec!["create docs", "create docs/new.txt"]
    );
    let deleted: BTreeSet<String> = server_steps(&plan)
        .into_iter()
        .filter(|(k, _)| *k == Delete)
        .map(|(_, n)| n)
        .collect();
    assert_eq!(
        deleted,
        BTreeSet::from(["a.txt".into(), "b.txt".into(), "c.txt".into()])
    );
}

#[test]
fn both_moved_the_server_move_wins_and_local_edits_are_kept() {
    let mut w = base();
    w.rename(true, id(2), ROOT, "mine.txt")
        .edit(true, id(2), 10)
        .rename(false, id(2), id(1), "theirs.txt");
    let (plan, after) = w.sync();
    let mut want = tree(DOCS_A_B_C);
    want.remove("docs/a.txt");
    want.insert("docs/theirs.txt".into(), Some(10));
    assert_eq!(after, want);
    assert!(plan.conflicts.is_empty());
    assert_eq!(server_steps(&plan), vec![(Update, "theirs.txt".into())]);
}

#[test]
fn a_first_sync_adopts_matching_content_and_copies_the_rest() {
    let mut w = World::default();
    let nodes = |first: u32, b_tag: u32| {
        vec![
            node(id(first), ROOT, "docs", None),
            node(id(first + 1), id(first), "a.txt", Some(content(1))),
            node(id(first + 2), id(first), "b.txt", Some(content(b_tag))),
        ]
    };
    for n in nodes(10, 2) {
        w.put(true, n);
    }
    for n in nodes(20, 3) {
        w.put(false, n);
    }
    let (plan, after) = w.sync();
    let copy = format!("docs/{}", copy_name("b.txt"));
    assert_eq!(
        after,
        tree(&[
            ("docs", None),
            ("docs/a.txt", Some(1)),
            ("docs/b.txt", Some(3)),
            (&copy, Some(2))
        ])
    );
    assert_eq!(
        server_steps(&plan),
        vec![(Create, copy_name("b.txt"))],
        "nothing else is uploaded"
    );
    assert_eq!(
        disk_steps(&plan),
        vec![
            "stash docs/b.txt",
            "create docs/b.txt",
            format!("unstash {copy}").as_str()
        ]
    );
    assert!(
        plan.target.contains_key(&id(21)),
        "the server's entries are adopted"
    );
}

#[test]
fn folders_come_before_their_contents_and_contents_are_deleted_first() {
    let mut w = base();
    w.put(true, node(id(20), ROOT, "new", None))
        .put(true, node(id(21), id(20), "x.txt", Some(content(5))))
        .delete(true, id(1));
    let (plan, _) = w.sync();
    let steps = server_steps(&plan);
    let at = |k: StepKind, name: &str| {
        steps
            .iter()
            .position(|s| *s == (k, name.to_owned()))
            .unwrap()
    };
    assert!(at(Create, "new") < at(Create, "x.txt"));
    assert!(at(Delete, "a.txt") < at(Delete, "docs"));
}

#[test]
fn swapped_names_go_through_a_temporary_name() {
    let mut w = base();
    w.rename(true, id(2), id(1), "b.txt")
        .rename(true, id(3), id(1), "a.txt");
    let (plan, after) = w.sync();
    assert_eq!(after.get("docs/a.txt"), Some(&Some(2)));
    assert_eq!(after.get("docs/b.txt"), Some(&Some(1)));
    assert!(
        plan.server
            .iter()
            .any(|s| s.node.name.starts_with(TEMP_PREFIX))
    );

    let mut w = base();
    w.rename(false, id(2), id(1), "x.txt")
        .rename(false, id(3), id(1), "a.txt")
        .rename(false, id(2), id(1), "b.txt");
    let (_, after) = w.sync();
    assert_eq!(after.get("docs/a.txt"), Some(&Some(2)));
    assert_eq!(after.get("docs/b.txt"), Some(&Some(1)));
}

#[test]
fn folders_moved_into_each_other_do_not_loop() {
    let mut w = World::default();
    w.dir(id(1), ROOT, "A").dir(id(2), ROOT, "B");
    w.rename(true, id(1), id(2), "A")
        .rename(false, id(2), id(1), "B");
    let (_, after) = w.sync();
    assert_eq!(
        after,
        tree(&[("A", None), ("A/B", None)]),
        "the server's move wins"
    );
}

#[test]
fn case_only_renames_are_applied_both_ways() {
    let mut w = World::default();
    w.file(id(1), ROOT, "notes.txt", 1)
        .rename(true, id(1), ROOT, "Notes.txt");
    let (plan, _) = w.sync();
    assert_eq!(server_steps(&plan), vec![(Move, "Notes.txt".into())]);

    let mut w = World::default();
    w.file(id(1), ROOT, "notes.txt", 1)
        .rename(false, id(1), ROOT, "Notes.txt");
    let (plan, after) = w.sync();
    assert_eq!(
        disk_steps(&plan),
        vec!["stash notes.txt", "unstash Notes.txt"]
    );
    assert_eq!(after, tree(&[("Notes.txt", Some(1))]));
}

#[test]
fn names_that_collide_by_case_become_conflicted_copies() {
    // Two local files differing only in case (possible on Linux).
    let mut w = World::default();
    w.file(id(1), ROOT, "a.txt", 1)
        .put(true, node(id(2), ROOT, "A.txt", Some(content(2))));
    let (_, after) = w.sync();
    assert_eq!(
        after,
        tree(&[("a.txt", Some(1)), (&copy_name("A.txt"), Some(2))])
    );

    // A download colliding with a different local file.
    let mut w = World::default();
    w.put(true, node(id(1), ROOT, "Report.pdf", Some(content(1))))
        .put(false, node(id(2), ROOT, "report.pdf", Some(content(2))));
    let (plan, after) = w.sync();
    assert_eq!(
        after,
        tree(&[("report.pdf", Some(2)), (&copy_name("Report.pdf"), Some(1))])
    );
    assert_eq!(plan.conflicts.len(), 1);
}

#[test]
fn only_the_executable_bit_changing_is_synced_without_content() {
    let mut w = base();
    let mut n = w.get(false, id(2));
    n.content.as_mut().unwrap().exec = true;
    w.put(false, n);
    let (plan, _) = w.sync();
    assert_eq!(disk_steps(&plan), vec!["chmod docs/a.txt true"]);

    let mut w = base();
    let mut n = w.get(true, id(3));
    n.content.as_mut().unwrap().exec = true;
    w.put(true, n).edit(false, id(3), 20);
    let (plan, after) = w.sync();
    assert!(plan.conflicts.is_empty(), "a mode change and an edit merge");
    assert!(plan.target[&id(3)].content.as_ref().unwrap().exec);
    assert_eq!(after.get("docs/b.txt"), Some(&Some(20)));
}

#[test]
fn unreadable_entries_are_never_applied() {
    let mut w = base();
    // A synced entry whose new state cannot be read stays as it was.
    let r = w.remote.live.remove(&id(2)).unwrap();
    w.remote.unreadable.insert(r.node.id);
    // A new unreadable folder, with a readable file inside.
    w.remote.unreadable.insert(id(40));
    w.put(false, node(id(41), id(40), "inside.txt", Some(content(9))));
    let plan = w.plan();
    assert!(plan.is_empty(), "{:?} {:?}", plan.disk, plan.server);
}

#[test]
fn busy_files_count_as_unchanged_and_new_busy_files_wait() {
    let mut w = base();
    w.local.get_mut(&id(2)).unwrap().node.content = None;
    w.put(true, node(id(30), ROOT, "busy.txt", None));
    w.local.get_mut(&id(30)).unwrap().node.kind = EntryKind::File;
    let plan = w.plan();
    assert!(plan.is_empty(), "{:?} {:?}", plan.disk, plan.server);
}

/// A point a run can stop at. `ahead`: what the next step records before its rename (an
/// unstash's progress, a create's or download's inode) is written, the rename is not done.
#[derive(Debug, Clone, Copy)]
enum Stop {
    /// After this many placement steps, the last not recorded yet.
    Placing(usize, bool),
    /// After every placement step and this many commits, none recorded yet.
    Committing(usize),
    /// After everything else and this many downloads, the last not recorded yet.
    Downloading(usize, bool),
}

/// Every point a run can stop at.
fn stops(plan: &Plan) -> Vec<Stop> {
    let writes_ahead = |s: &DiskStep| {
        matches!(
            s,
            DiskStep::Unstash { .. } | DiskStep::Create { .. } | DiskStep::Download { .. }
        )
    };
    let mut points: Vec<Stop> = (0..=plan.disk.len())
        .map(|k| Stop::Placing(k, false))
        .collect();
    points.extend(
        (0..plan.disk.len())
            .filter(|k| writes_ahead(&plan.disk[*k]))
            .map(|k| Stop::Placing(k, true)),
    );
    points.extend((1..=plan.server.len()).map(Stop::Committing));
    points.extend((1..=plan.downloads.len()).map(|m| Stop::Downloading(m, false)));
    points.extend(
        (0..plan.downloads.len())
            .filter(|m| writes_ahead(&plan.downloads[*m]))
            .map(|m| Stop::Downloading(m, true)),
    );
    points
}

fn write(synced: &mut SyncedTree, records: Vec<(EntryId, Record)>) {
    for (i, record) in records {
        match record {
            Record::Put(row) => {
                synced.insert(i, row);
            }
            Record::Remove => {
                synced.remove(&i);
            }
        }
    }
}

/// Records progress for `id` as the disk shows it now (or at `at`, for an item about to be
/// renamed there).
fn record(
    synced: &mut SyncedTree,
    progress: &Progress,
    disk: &Disk,
    id: EntryId,
    at: Option<&[String]>,
) {
    let fingerprint = progress.on_disk(id).map(|(n, path)| {
        let item = &disk[at.unwrap_or(&path)];
        Fingerprint {
            size: n.content.as_ref().map_or(0, |c| c.size),
            mtime_ns: item.mtime_ns,
            inode: item.inode,
        }
    });
    let records = progress.record(id, synced, fingerprint);
    write(synced, records);
}

/// What a run writes just before a step's rename. Returns whether it has already noted the
/// step as done (an unstash is recorded in full ahead of its rename).
fn before(
    step: &DiskStep,
    progress: &mut Progress,
    synced: &mut SyncedTree,
    disk: &Disk,
    next_inode: u64,
) -> bool {
    match step {
        DiskStep::Unstash { id, name, .. } => {
            let mut slot = stash_slot(*id);
            slot.push(name.clone());
            progress.disk_done(step);
            record(synced, progress, disk, *id, Some(&slot));
            true
        }
        DiskStep::Create { id, .. } | DiskStep::Download { id, .. } => {
            let hint = progress.about_to_place(*id, synced, next_inode);
            write(synced, hint.into_iter().collect());
            false
        }
        _ => false,
    }
}

/// Carries out `plan` up to a stop, recording progress as a run does, then does what the
/// next run does first: puts back anything left stashed. Returns the synced tree it leaves.
fn run_until(
    synced: &SyncedTree,
    plan: &Plan,
    stop: Stop,
    disk: &mut Disk,
    server: &mut Server,
) -> SyncedTree {
    let mut synced = synced.clone();
    let mut progress = Progress::new(plan);
    let mut inodes = 2_000_000;
    for id in progress.without_steps() {
        record(&mut synced, &progress, disk, id, None);
    }
    let (placed, ahead) = match stop {
        Stop::Placing(k, ahead) => (k, ahead),
        _ => (plan.disk.len(), false),
    };
    let phase = |steps: &[DiskStep],
                 done: usize,
                 ahead: bool,
                 record_last: bool,
                 progress: &mut Progress,
                 synced: &mut SyncedTree,
                 disk: &mut Disk,
                 inodes: &mut u64| {
        for (i, step) in steps[..done].iter().enumerate() {
            let noted = before(step, progress, synced, disk, *inodes + 1);
            apply_disk(disk, std::slice::from_ref(step), &plan.target, inodes);
            if !noted {
                progress.disk_done(step);
                if record_last || ahead || i + 1 < done {
                    record(synced, progress, disk, step.id(), None);
                }
            }
        }
        if ahead {
            before(&steps[done], progress, synced, disk, *inodes + 1);
        }
    };
    let placing_only = matches!(stop, Stop::Placing(..));
    phase(
        &plan.disk,
        placed,
        ahead,
        !placing_only,
        &mut progress,
        &mut synced,
        disk,
        &mut inodes,
    );
    if !placing_only {
        let committed = match stop {
            Stop::Committing(n) => n,
            _ => plan.server.len(),
        };
        for step in &plan.server[..committed] {
            server.apply(std::slice::from_ref(step));
            progress.server_done(step, server.live.get(&step.node.id).map_or(0, |r| r.rev));
        }
        if let Stop::Downloading(m, ahead) = stop {
            for step in &plan.server {
                record(&mut synced, &progress, disk, step.node.id, None);
            }
            phase(
                &plan.downloads,
                m,
                ahead,
                false,
                &mut progress,
                &mut synced,
                disk,
                &mut inodes,
            );
        }
    }

    // The next run starts by putting back whatever is still stashed.
    let stashes: Vec<StashRecord> = plan
        .disk
        .iter()
        .filter_map(|s| match s {
            DiskStep::Stash { id, .. } => plan.stash_record(*id),
            _ => None,
        })
        .collect();
    let mut model = ModelDisk {
        disk,
        inodes: &mut inodes,
    };
    let (recovered, stuck) = recover_stashes(&stashes, &mut model);
    assert!(
        stuck.is_empty(),
        "nowhere to put {stuck:?} back on {:?}\nsteps {:?}\nstashes {stashes:#?}\nrecovered {recovered:?}",
        disk.keys().collect::<Vec<_>>(),
        disk_steps(plan)
    );
    for r in recovered {
        let stash = stashes.iter().find(|s| s.id == r.id).unwrap();
        let records = recovery_records(stash, &synced, disk[&r.place].inode, r.at_destination);
        write(&mut synced, records);
    }
    synced
}

/// Runs `first` on `world` up to a stop, then syncs again from what it left, and returns
/// where that ends.
fn stop_and_sync_again(world: &World, first: &Plan, stop: Stop) -> Tree {
    let mut disk = disk_of(&world.local);
    let mut server = Server::of(&world.remote);
    let mut w2 = world.clone();
    w2.synced = run_until(&world.synced, first, stop, &mut disk, &mut server);
    w2.local = scan(&disk, &w2.synced, &mut 70_000);
    w2.remote = server.remote();
    let second = w2.plan();
    if std::env::var_os("PLAN_DEBUG").is_some() {
        eprintln!("stop {stop:?} disk {:?}", disk.keys().collect::<Vec<_>>());
        let show = |p: &Plan| (disk_steps(p), server_steps(p));
        eprintln!(
            "first {:#?}\nsynced after stop {:#?}\nlocal after stop {:#?}\nsecond {:#?}",
            show(first),
            w2.synced
                .values()
                .map(|s| (&s.node.name, s.node.id, s.node.parent, s.fingerprint))
                .collect::<Vec<_>>(),
            w2.local
                .values()
                .map(|v| (&v.node.name, v.node.id, v.fingerprint))
                .collect::<Vec<_>>(),
            show(&second)
        );
    }
    converge(&second, &mut disk, &mut server, &mut 3_000_000)
}

#[test]
fn an_interrupted_run_is_finished_and_not_repeated() {
    let mut worlds = Vec::new();
    for change in 0..5 {
        let mut w = base();
        match change {
            0 => w.edit(true, id(2), 10).edit(false, id(2), 20),
            1 => w.edit(true, id(2), 10).delete(false, id(1)),
            2 => w.put(true, node(id(30), id(1), "new.txt", Some(content(7)))),
            3 => w
                .rename(true, id(2), id(1), "b.txt")
                .rename(true, id(3), id(1), "a.txt"),
            _ => w
                .delete(true, id(2))
                .rename(false, id(2), ROOT, "moved.txt")
                .edit(false, id(2), 20),
        };
        worlds.push(w);
    }
    for mut world in worlds {
        world.local = scan(&disk_of(&world.local), &world.synced, &mut 50_000);
        let (first, want) = world.sync();
        for stop in stops(&first) {
            assert_eq!(
                stop_and_sync_again(&world, &first, stop),
                want,
                "stopped at {stop:?}"
            );
        }
    }
}

// ---- 3.3 Conflicted copy names --------------------------------------------------------------

#[test]
fn conflicted_copy_names() {
    let name =
        |n: &str, dir: bool, device: &str, k: u32| conflicted_copy_name(n, dir, device, DATE, k);
    assert_eq!(
        name("report.pdf", false, "laptop", 1),
        "report (conflicted copy, laptop 2026-09-29).pdf"
    );
    assert_eq!(
        name("report.pdf", false, "laptop", 2),
        "report (conflicted copy, laptop 2026-09-29) 2.pdf"
    );
    assert_eq!(
        name("archive.tar.gz", false, "laptop", 1),
        "archive.tar (conflicted copy, laptop 2026-09-29).gz"
    );
    assert_eq!(
        name(".bashrc", false, "laptop", 1),
        ".bashrc (conflicted copy, laptop 2026-09-29)"
    );
    assert_eq!(
        name("photos.2024", true, "laptop", 1),
        "photos.2024 (conflicted copy, laptop 2026-09-29)"
    );
    assert_eq!(
        name("README", false, "laptop", 3),
        "README (conflicted copy, laptop 2026-09-29) 3"
    );
    assert_eq!(
        name("a.txt", false, "Yuri's Mac/Book: Pro", 1),
        "a (conflicted copy, Yuri-s Mac-Book- Pro 2026-09-29).txt"
    );
    assert_eq!(
        name("a.txt", false, " ", 1),
        "a (conflicted copy, unknown 2026-09-29).txt"
    );
    let long = format!("{}.txt", "x".repeat(250));
    let copy = name(&long, false, "laptop", 12);
    assert!(
        copy.len() <= naming::MAX_NAME_BYTES && copy.ends_with(") 12.txt"),
        "{copy}"
    );
    let odd = format!("a.{}", "e".repeat(200));
    for n in [
        name(&odd, false, &"d".repeat(80), 7),
        copy,
        name("ünïcödé.txt", false, "laptop", 1),
    ] {
        assert!(
            naming::validate(&n).is_ok() && n.len() <= naming::MAX_NAME_BYTES,
            "{n}"
        );
    }
}

#[test]
fn a_taken_conflicted_copy_name_gets_a_number() {
    let mut w = base();
    w.file(id(9), id(1), &copy_name("a.txt"), 9);
    w.edit(true, id(2), 10).edit(false, id(2), 20);
    let (_, after) = w.sync();
    let second = format!(
        "docs/{}",
        conflicted_copy_name("a.txt", false, DEVICE, DATE, 2)
    );
    assert_eq!(after.get(&second), Some(&Some(10)), "{after:?}");
    assert_eq!(
        after.get(&format!("docs/{}", copy_name("a.txt"))),
        Some(&Some(9))
    );
}

// ---- 3.4 Guard rails ------------------------------------------------------------------------

#[test]
fn the_deletion_thresholds() {
    for (deleted, synced, stop) in [
        (0, 0, false),
        (4, 4, false),
        (5, 25, false),
        (5, 24, true),
        (20, 100, false),
        (21, 100, true),
        (25, 1_000, false),
        (26, 1_000, true),
        (26, 100_000, true),
    ] {
        assert_eq!(
            needs_confirmation(deleted, synced),
            stop,
            "{deleted} of {synced}"
        );
    }
}

#[test]
fn deletions_are_counted_in_both_directions() {
    let mut w = World::default();
    for i in 1..=6 {
        w.file(id(i), ROOT, &format!("f{i}.txt"), i);
    }
    w.delete(true, id(1))
        .delete(true, id(2))
        .delete(true, id(3));
    w.delete(false, id(4)).delete(false, id(5));
    let plan = w.plan();
    assert_eq!(
        deletions(&plan, &w.synced),
        vec!["f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt"]
    );
    assert!(needs_confirmation(5, w.synced.len()));

    // Deleted on both sides: nothing left to delete.
    let mut w = World::default();
    w.file(id(1), ROOT, "a.txt", 1)
        .delete(true, id(1))
        .delete(false, id(1));
    assert!(deletions(&w.plan(), &w.synced).is_empty());
}

#[test]
fn the_folder_checks() {
    let here = (1, 100);
    let present = |empty| FolderState::Present {
        empty,
        identity: here,
    };
    assert!(
        check_folder(FolderState::Missing, 0, None).is_ok(),
        "first sync: created"
    );
    assert!(check_folder(FolderState::Missing, 3, Some(here)).is_err());
    assert!(
        check_folder(FolderState::Missing, 0, Some(here)).is_err(),
        "synced before, even if empty"
    );
    assert!(check_folder(FolderState::Unreadable, 0, None).is_err());
    assert!(
        check_folder(present(true), 3, Some((2, 100))).is_err(),
        "an unmounted drive"
    );
    assert!(
        check_folder(present(true), 3, Some((1, 101))).is_err(),
        "recreated elsewhere"
    );
    assert!(
        check_folder(present(true), 3, Some(here)).is_ok(),
        "emptied by hand: the guard decides"
    );
    assert!(check_folder(present(true), 0, Some((2, 2))).is_ok());
    assert!(check_folder(present(false), 3, Some((2, 2))).is_ok());
}

// ---- 3.5 Randomized histories ---------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const NAMES: &[&str] = &["a", "A", "b", "c.txt", "C.txt", "d", "e.md"];

struct Gen {
    rng: Rng,
    ids: u32,
    tags: u32,
}

impl Gen {
    fn id(&mut self) -> EntryId {
        self.ids += 1;
        id(self.ids)
    }

    /// New content: sometimes one of a few shared versions, so both sides can write the
    /// same thing independently.
    fn content(&mut self) -> Content {
        if self.rng.chance(25) {
            content(1 + self.rng.below(3) as u32)
        } else {
            self.tags += 1;
            content(self.tags)
        }
    }

    fn name(&mut self) -> &'static str {
        NAMES[self.rng.below(NAMES.len())]
    }

    fn op(&mut self, w: &mut World, local: bool) {
        let nodes = w.nodes(local);
        let pairs: Vec<(EntryId, EntryId)> = nodes.iter().map(|n| (n.id, n.parent)).collect();
        let mut dirs = vec![ROOT];
        dirs.extend(nodes.iter().filter(|n| n.is_dir()).map(|n| n.id));
        let files: Vec<&Node> = nodes.iter().filter(|n| !n.is_dir()).collect();
        match self.rng.below(7) {
            op @ (0 | 1) => {
                let parent = dirs[self.rng.below(dirs.len())];
                let name = self.name();
                if w.free(local, parent, name, None) {
                    let content = (op == 0).then(|| self.content());
                    let new = node(self.id(), parent, name, content);
                    w.put(local, new);
                }
            }
            2 | 3 if !files.is_empty() => {
                let mut n = files[self.rng.below(files.len())].clone();
                let exec = n.content.as_ref().unwrap().exec;
                n.content = Some(Content {
                    exec,
                    ..self.content()
                });
                w.put(local, n);
            }
            4 if !files.is_empty() => {
                let mut n = files[self.rng.below(files.len())].clone();
                let c = n.content.as_mut().unwrap();
                c.exec = !c.exec;
                w.put(local, n);
            }
            5 if !nodes.is_empty() => {
                let mut n = nodes[self.rng.below(nodes.len())].clone();
                let inside = below(&pairs, n.id);
                let parent = dirs[self.rng.below(dirs.len())];
                let name = self.name();
                if !inside.contains(&parent) && w.free(local, parent, name, Some(n.id)) {
                    n.parent = parent;
                    n.name = name.into();
                    w.put(local, n);
                }
            }
            6 if !nodes.is_empty() => {
                let victim = nodes[self.rng.below(nodes.len())].id;
                w.delete(local, victim);
            }
            _ => {}
        }
    }
}

fn file_tags(nodes: &[Node]) -> BTreeSet<u32> {
    nodes
        .iter()
        .filter_map(|n| n.content.as_ref().map(tag))
        .collect()
}

/// Random synced trees, random edits on each side, then a sync, which must converge, keep
/// every version either side wrote, and end the same way if it is stopped after any
/// number of commits and run again.
#[test]
fn random_histories_converge_without_losing_versions() {
    // KLENBA_SEEDS=<n> runs more histories, stopping each at every point instead of three.
    let (seeds, every_stop) = match std::env::var("KLENBA_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok())
    {
        Some(n) => (n, true),
        None => (3_000u64, false),
    };
    for seed in 0..seeds {
        let mut g = Gen {
            rng: Rng(seed),
            ids: 0,
            tags: 1_000,
        };
        let mut w = World::default();
        for _ in 0..g.rng.below(12) {
            let dirs: Vec<EntryId> = std::iter::once(ROOT)
                .chain(w.nodes(false).iter().filter(|n| n.is_dir()).map(|n| n.id))
                .collect();
            let parent = dirs[g.rng.below(dirs.len())];
            let name = g.name();
            if w.free(false, parent, name, None) {
                g.tags += 1;
                let content = g.rng.chance(60).then(|| content(g.tags));
                let n = node(g.id(), parent, name, content);
                w.both(n);
            }
        }
        let base_tags = file_tags(&w.nodes(false));
        for _ in 0..g.rng.below(7) {
            g.op(&mut w, true);
        }
        for _ in 0..g.rng.below(7) {
            g.op(&mut w, false);
        }
        let written: BTreeSet<u32> = file_tags(&w.nodes(true))
            .union(&file_tags(&w.nodes(false)))
            .filter(|t| !base_tags.contains(t))
            .copied()
            .collect();

        let run = std::panic::catch_unwind(|| {
            let disk = disk_of(&w.local);
            let mut w1 = w.clone();
            w1.local = scan(&disk, &w.synced, &mut 50_000);
            let first = w1.plan();
            let after = converge(
                &first,
                &mut disk.clone(),
                &mut Server::of(&w.remote),
                &mut 1_000_000,
            );
            for t in &written {
                assert!(
                    after.values().any(|v| *v == Some(*t)),
                    "version {t} was lost: {after:?}"
                );
            }

            // Stopped part way and run again: ends the same way.
            let points = stops(&first);
            let picked: Vec<Stop> = if every_stop {
                points.clone()
            } else {
                (0..3)
                    .map(|k| points[(seed as usize * 7919 + k * 104_729) % points.len()])
                    .collect()
            };
            // A stop can settle an ambiguity differently (say, a file moved and a new one
            // made in its place looks like an edit until the new one is moved aside), so the
            // result need not be identical: but nothing written is lost, nothing is on disk
            // more often, and no conflict is settled twice (a copy of a copy).
            let count = |tree: &Tree| {
                let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
                for t in tree.values().flatten() {
                    *counts.entry(*t).or_default() += 1;
                }
                counts
            };
            let copies_of_copies = |tree: &Tree| {
                tree.keys()
                    .filter(|p| {
                        p.rsplit('/')
                            .next()
                            .is_some_and(|name| name.matches("(conflicted copy").count() > 1)
                    })
                    .count()
            };
            for stop in picked {
                let again = stop_and_sync_again(&w1, &first, stop);
                let (before, now) = (count(&after), count(&again));
                for t in &written {
                    assert!(
                        now.contains_key(t),
                        "stopped at {stop:?}: version {t} was lost: {again:?}"
                    );
                }
                for (t, n) in &now {
                    assert!(
                        *n <= before.get(t).copied().unwrap_or(1),
                        "stopped at {stop:?}: {t} duplicated: {again:?} vs {after:?}"
                    );
                }
                assert!(
                    copies_of_copies(&again) <= copies_of_copies(&after),
                    "stopped at {stop:?}: a conflict settled twice: {again:?} vs {after:?}"
                );
            }
        });
        if let Err(e) = run {
            let local: Vec<Node> = w.nodes(true);
            let remote: Vec<(Node, u64)> = w
                .nodes(false)
                .into_iter()
                .map(|n| (n.clone(), w.remote.live[&n.id].rev))
                .collect();
            let synced: Vec<&Node> = w.synced.values().map(|s| &s.node).collect();
            eprintln!("seed {seed}\nsynced {synced:#?}\nlocal {local:#?}\nremote {remote:#?}");
            std::panic::resume_unwind(e);
        }
    }
}

// ---- Held entries ---------------------------------------------------------------------------

/// What the scan skipped at `path`, for `reason`, as it found it.
fn skipped(path: &str, fingerprint: Option<Fingerprint>, reason: SkipReason) -> Skipped {
    Skipped {
        path: path.into(),
        components: Some(path.split('/').map(str::to_owned).collect()),
        fingerprint,
        reason,
    }
}

/// A symbolic link the scan skipped at `path`.
fn link_at(path: &str) -> Skipped {
    let link = Fingerprint {
        size: 0,
        mtime_ns: 5,
        inode: 999,
    };
    skipped(path, Some(link), SkipReason::Symlink)
}

/// An item the scan skipped at `path` for its name, found with `fingerprint`.
fn named(path: &str, fingerprint: Option<Fingerprint>) -> Skipped {
    skipped(
        path,
        fingerprint,
        SkipReason::InvalidName("no colons".into()),
    )
}

fn fingerprint_of(w: &World, i: EntryId) -> Fingerprint {
    w.synced[&i].fingerprint.unwrap()
}

fn set(ids: &[EntryId]) -> HashSet<EntryId> {
    ids.iter().copied().collect()
}

#[test]
fn a_skipped_item_holds_the_synced_entry_at_its_path() {
    let mut w = World::default();
    w.dir(id(1), ROOT, "docs")
        .file(id(2), id(1), "a.txt", 1)
        .file(id(3), ROOT, "b.txt", 2);
    w.local.remove(&id(3));
    let skipped = [link_at("new-link"), link_at("b.txt")];
    let found = held(&skipped, &[], &w.synced, &w.local);
    assert_eq!(found.entries, set(&[id(3)]));
    assert_eq!(found.items, HashSet::from([1]), "only b.txt holds an entry");
    // In another normalization form, as macOS may spell it.
    let mut w = World::default();
    w.file(id(4), ROOT, "caf\u{e9}.txt", 1);
    w.local.remove(&id(4));
    let skipped = [link_at("cafe\u{301}.txt")];
    assert_eq!(
        held(&skipped, &[], &w.synced, &w.local).entries,
        set(&[id(4)])
    );
}

#[test]
fn a_synced_item_renamed_to_a_forbidden_name_is_held_as_found_unchanged() {
    let mut w = World::default();
    w.file(id(1), ROOT, "notes.txt", 1).dir(id(2), ROOT, "docs");
    w.local.remove(&id(1));
    w.local.remove(&id(2));
    let notes = fingerprint_of(&w, id(1));
    let skipped = [
        named("notes:v2.txt", Some(notes)),
        // A folder's own time changes as its contents do: its inode is enough.
        named(
            "docs?",
            Some(Fingerprint {
                mtime_ns: 99,
                ..fingerprint_of(&w, id(2))
            }),
        ),
    ];
    assert_eq!(
        held(&skipped, &[], &w.synced, &w.local).entries,
        set(&[id(1), id(2)])
    );
    // Its inode alone, as a new file reusing it would have, holds nothing.
    let edited = Fingerprint {
        mtime_ns: notes.mtime_ns + 1,
        ..notes
    };
    let skipped = [named("notes:v2.txt", Some(edited))];
    assert!(held(&skipped, &[], &w.synced, &w.local).entries.is_empty());
}

#[test]
fn a_link_with_a_deleted_entrys_inode_holds_nothing() {
    let mut w = World::default();
    w.file(id(1), ROOT, "notes.txt", 1);
    w.local.remove(&id(1));
    let reused = skipped(
        "new-link",
        Some(fingerprint_of(&w, id(1))),
        SkipReason::Symlink,
    );
    assert!(held(&[reused], &[], &w.synced, &w.local).entries.is_empty());
}

#[test]
fn an_entry_found_elsewhere_on_disk_is_not_held() {
    // Moved, then a link put at its old path.
    let mut w = World::default();
    w.file(id(1), ROOT, "notes.txt", 1);
    w.rename(true, id(1), ROOT, "moved.txt");
    let skipped = [link_at("notes.txt")];
    assert!(held(&skipped, &[], &w.synced, &w.local).entries.is_empty());
}

#[test]
fn everything_below_a_held_folder_is_held_but_what_moved_out() {
    let mut w = World::default();
    w.dir(id(1), ROOT, "Projects")
        .dir(id(2), id(1), "app")
        .file(id(3), id(2), "main.rs", 1)
        .file(id(4), id(1), "notes.txt", 2)
        .file(id(5), id(1), "out.txt", 3);
    w.delete(true, id(1));
    w.put(true, node(id(5), ROOT, "out.txt", Some(content(3))));
    let skipped = [link_at("Projects")];
    assert_eq!(
        held(&skipped, &[], &w.synced, &w.local).entries,
        set(&[id(1), id(2), id(3), id(4)])
    );
}

#[test]
fn a_synced_file_that_cannot_be_read_is_held_and_a_new_one_is_not() {
    let mut w = World::default();
    w.file(id(1), ROOT, "secret.txt", 1);
    assert_eq!(
        held(&[], &[id(1), id(2)], &w.synced, &w.local).entries,
        set(&[id(1)])
    );
}

/// A world where `x.txt` (2) inside `docs` (1) is held, with `change` made on the server.
fn held_world(change: impl FnOnce(&mut World)) -> World {
    let mut w = World::default();
    w.dir(id(1), ROOT, "docs")
        .file(id(2), id(1), "x.txt", 1)
        .file(id(3), ROOT, "other.txt", 2);
    w.local.remove(&id(2));
    w.held = set(&[id(2)]);
    change(&mut w);
    w
}

/// The plan leaves the held `x.txt` alone: no step, no deletion, nothing recorded.
fn assert_left_alone(w: &World) -> Plan {
    let plan = w.plan();
    let steps = |p: &Plan| {
        let mut ids: Vec<EntryId> = p.server.iter().map(|s| s.node.id).collect();
        ids.extend(p.disk.iter().chain(&p.downloads).map(|s| s.id()));
        ids
    };
    assert!(
        !steps(&plan).contains(&id(2)),
        "{:?} {:?}",
        plan.disk,
        plan.server
    );
    assert!(deletions(&plan, &w.synced).is_empty(), "{:?}", plan.disk);
    assert!(plan.forget.is_empty(), "{:?}", plan.forget);
    assert!(
        Progress::new(&plan)
            .record(id(2), &w.synced, None)
            .is_empty()
    );
    plan
}

#[test]
fn a_held_entry_is_neither_deleted_nor_changed_by_the_server() {
    // Unchanged on the server: the skipped item is not taken for a deletion here.
    assert!(assert_left_alone(&held_world(|_| {})).is_empty());
    // Edited, moved or deleted there: none of it is written over what is on disk here.
    assert_left_alone(&held_world(|w| {
        w.edit(false, id(2), 9);
    }));
    assert_left_alone(&held_world(|w| {
        w.rename(false, id(2), ROOT, "moved.txt");
    }));
    assert_left_alone(&held_world(|w| {
        w.delete(false, id(2));
    }));
}

#[test]
fn a_folder_the_server_deleted_around_a_held_entry_stays() {
    let w = held_world(|w| {
        w.delete(false, id(1));
    });
    let plan = assert_left_alone(&w);
    assert!(plan.is_empty(), "{:?} {:?}", plan.disk, plan.server);
    // Changes beside it still sync.
    let w = held_world(|w| {
        w.delete(false, id(1));
        w.edit(false, id(3), 7);
    });
    let plan = assert_left_alone(&w);
    assert_eq!(disk_steps(&plan).len(), 1, "{:?}", plan.downloads);
}
