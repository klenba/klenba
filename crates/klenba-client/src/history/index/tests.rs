//! The index gives the answers that replaying the history gives: compared on generated
//! histories, with the replaying functions as the reference.

use std::collections::{BTreeSet, HashMap};

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::naming::normalize;
use klenba_protocol::DeviceId;

use super::*;
use crate::history::browse::{Item, items};
use crate::history::show::entries;
use crate::history::timeline::timeline;
use crate::history::tree::Tree;
use crate::history::versions::file_history;
use crate::sync::model::Content;

/// `browse::items` as it was before it counted the holders of each name: the reference
/// for the version that does.
fn items_scanning(history: &[Revision], path: &[String]) -> Vec<Item> {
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
    // Which name in the folder each entry holds now.
    let mut holds: HashMap<EntryId, String> = HashMap::new();
    for r in history {
        let was = holds.remove(&r.id);
        if let Body::Live { name, .. } = &r.body
            && folders.contains(&r.parent)
        {
            let key = normalize(name);
            holds.insert(r.id, key.clone());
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
            && holds.get(&r.id) != Some(&old)
            && !holds.values().any(|held| *held == old)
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

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Names that differ only in case or Unicode form are the same name to the sync.
const NAMES: [&str; 10] = [
    "a.txt",
    "A.TXT",
    "b.txt",
    "docs",
    "Docs",
    "x",
    "caf\u{e9}",
    "cafe\u{301}",
    "y",
    "Y",
];

struct Made {
    id: EntryId,
    kind: EntryKind,
    parent: EntryId,
    name: String,
    live: bool,
    rev: u64,
}

fn entry_id(n: usize) -> EntryId {
    let mut bytes = [7u8; 16];
    bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
    EntryId::from_bytes(bytes)
}

struct Gen {
    rng: Rng,
    made: Vec<Made>,
    history: Vec<Revision>,
    seq: u64,
    time: i64,
}

impl Gen {
    /// Saves a revision of an entry that exists, or of a new one.
    fn record(&mut self, which: Option<usize>, body: Body, kind: EntryKind, parent: EntryId) {
        const DEVICES: [Option<[u8; 16]>; 3] = [None, Some([1; 16]), Some([2; 16])];
        self.seq += 1;
        self.time += self.rng.below(130) as i64;
        let (id, rev) = match which {
            Some(i) => {
                self.made[i].rev += 1;
                (self.made[i].id, self.made[i].rev)
            }
            None => (entry_id(self.made.len() + 1), 1),
        };
        let device = DEVICES[self.rng.below(DEVICES.len())].map(DeviceId::from_bytes);
        self.history.push(Revision {
            seq: self.seq,
            id,
            rev,
            parent,
            kind,
            saved_at: self.time,
            device,
            body,
        });
    }

    fn body(kind: EntryKind, name: &str, size: u64, mtime: i64) -> Body {
        Body::Live {
            name: name.into(),
            mtime_ns: mtime,
            content: (kind == EntryKind::File).then(|| Content {
                size,
                exec: false,
                chunks: vec![],
            }),
        }
    }

    /// Whether the entry and every folder above it is live.
    fn reached(&self, mut at: usize) -> bool {
        loop {
            if !self.made[at].live {
                return false;
            }
            match self.made.iter().position(|m| m.id == self.made[at].parent) {
                Some(up) => at = up,
                None => return true,
            }
        }
    }

    /// Whether no other live entry in the folder has the name.
    fn free(&self, parent: EntryId, name: &str, except: Option<usize>) -> bool {
        !self.made.iter().enumerate().any(|(i, m)| {
            Some(i) != except
                && m.live
                && m.parent == parent
                && normalize(&m.name) == normalize(name)
        })
    }

    fn some_folder(&mut self, folders: &[usize]) -> EntryId {
        if folders.is_empty() || self.rng.chance(30) {
            EntryId::ROOT
        } else {
            self.made[folders[self.rng.below(folders.len())]].id
        }
    }
}

/// A history the server could have produced: names are unique among the live entries of a
/// folder, nothing is moved into itself, and every change is to an entry that can be
/// reached. A folder can be deleted with entries still in it, as the client may do it.
fn generate(seed: u64, steps: usize) -> Vec<Revision> {
    let mut g = Gen {
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        made: Vec::new(),
        history: Vec::new(),
        seq: 0,
        time: 1_000,
    };
    for _ in 0..steps {
        let reachable: Vec<usize> = (0..g.made.len()).filter(|&i| g.reached(i)).collect();
        let folders: Vec<usize> = reachable
            .iter()
            .copied()
            .filter(|&i| g.made[i].kind == EntryKind::Dir)
            .collect();
        let name = NAMES[g.rng.below(NAMES.len())].to_owned();
        let action = g.rng.below(100);
        if action < 40 {
            let parent = g.some_folder(&folders);
            if !g.free(parent, &name, None) {
                continue;
            }
            let kind = if g.rng.chance(40) {
                EntryKind::Dir
            } else {
                EntryKind::File
            };
            let (size, time) = (g.rng.below(5) as u64, g.time);
            g.record(None, Gen::body(kind, &name, size, time), kind, parent);
            let id = g.history[g.history.len() - 1].id;
            g.made.push(Made {
                id,
                kind,
                parent,
                name,
                live: true,
                rev: 1,
            });
            continue;
        }
        if reachable.is_empty() {
            continue;
        }
        let i = reachable[g.rng.below(reachable.len())];
        let (kind, parent) = (g.made[i].kind, g.made[i].parent);
        match action {
            40..=64 => {
                // Sometimes saved again with nothing changed.
                let size = if g.rng.chance(30) {
                    1
                } else {
                    g.rng.below(5) as u64
                };
                let mtime = if g.rng.chance(30) { 5 } else { g.time };
                let current = g.made[i].name.clone();
                g.record(
                    Some(i),
                    Gen::body(kind, &current, size, mtime),
                    kind,
                    parent,
                );
            }
            65..=74 => {
                if !g.free(parent, &name, Some(i)) {
                    continue;
                }
                g.record(Some(i), Gen::body(kind, &name, 1, 5), kind, parent);
                g.made[i].name = name;
            }
            75..=84 => {
                let to = g.some_folder(&folders);
                // Not into itself, or anything inside it.
                let (mut up, mut inside) = (to, false);
                while let Some(m) = g.made.iter().find(|m| m.id == up) {
                    inside |= m.id == g.made[i].id;
                    up = m.parent;
                }
                let keep = g.made[i].name.clone();
                if inside || !g.free(to, &keep, Some(i)) {
                    continue;
                }
                g.record(Some(i), Gen::body(kind, &keep, 1, 5), kind, to);
                g.made[i].parent = to;
            }
            85..=96 => {
                g.record(Some(i), Body::Deleted, kind, parent);
                g.made[i].live = false;
            }
            _ => {
                g.record(Some(i), Body::Unreadable, kind, parent);
                g.made[i].live = false;
            }
        }
    }
    g.history
}

/// Every path anything was at, in the forms the sync treats as the same, and some that
/// were never there.
fn paths(history: &[Revision]) -> BTreeSet<Vec<String>> {
    let mut found: BTreeSet<Vec<String>> = BTreeSet::new();
    found.insert(Vec::new());
    found.insert(vec!["nope".into()]);
    found.insert(vec!["docs".into(), "nope".into()]);
    let mut tree = Tree::default();
    for r in history {
        let before = tree.path(r.id);
        tree.apply(r);
        for path in [before, tree.path(r.id)].into_iter().flatten() {
            for end in 1..=path.len() {
                found.insert(path[..end].to_vec());
                let mut upper = path[..end].to_vec();
                let last = upper.last_mut().unwrap();
                *last = last.to_uppercase();
                found.insert(upper);
            }
        }
    }
    found
}

fn names() -> HashMap<DeviceId, String> {
    HashMap::from([(DeviceId::from_bytes([1; 16]), "omarchy".to_owned())])
}

/// How the index picks the revisions to look at.
struct Picks {
    file: fn(&HistoryIndex, &[Revision], &[String]) -> Vec<Revision>,
    listing: fn(&HistoryIndex, &[Revision], &[String]) -> Vec<Revision>,
    changes: fn(&HistoryIndex, &[Revision], &[String]) -> Vec<Revision>,
}

const REAL: Picks = Picks {
    file: HistoryIndex::file,
    listing: HistoryIndex::listing,
    changes: HistoryIndex::changes,
};

/// Where the lookups over the index and over everything disagree.
fn differences(history: &[Revision], picks: &Picks) -> Vec<String> {
    let index = HistoryIndex::build(history);
    let mut wrong = Vec::new();
    for path in paths(history) {
        let (file, listing, changes) = (
            (picks.file)(&index, history, &path),
            (picks.listing)(&index, history, &path),
            (picks.changes)(&index, history, &path),
        );
        let mut check = |what: &str, same: bool| {
            if !same {
                wrong.push(format!("{what} at {path:?}"));
            }
        };
        check("kind", kind_at(&file, &path) == kind_at(history, &path));
        check(
            "versions",
            file_history(&file, &path) == file_history(history, &path),
        );
        check("items", items(&listing, &path) == items(history, &path));
        check(
            "changes",
            timeline(&changes, &path) == timeline(history, &path),
        );
    }
    wrong
}

/// Every lookup over the index against replaying, on the histories of these seeds.
fn compare_many(seeds: std::ops::RangeInclusive<u64>) -> usize {
    let mut checked = 0;
    for seed in seeds {
        let history = generate(seed, 20 + (seed as usize % 7) * 12);
        let wrong = differences(&history, &REAL);
        assert!(
            wrong.is_empty(),
            "seed {seed}: {:?} of {} revisions",
            &wrong[..wrong.len().min(3)],
            history.len()
        );
        checked += history.len();
    }
    checked
}

#[test]
fn the_index_gives_the_answers_that_replaying_gives() {
    let checked = compare_many(1..=500);
    assert!(checked > 20_000, "the histories were too small: {checked}");
}

/// The thorough run, for after a change to the index: `cargo test --release -p
/// klenba-client --lib -- --ignored thorough`.
#[test]
#[ignore = "thorough: tens of thousands of histories"]
fn thorough_the_index_gives_the_answers_that_replaying_gives() {
    let checked = compare_many(1..=20_000);
    assert!(checked > 500_000, "the histories were too small: {checked}");
}

#[test]
fn the_listings_the_commands_print_are_the_same() {
    let when = |t: i64| t.to_string();
    for seed in 1..=100u64 {
        let history = generate(seed, 60);
        let index = HistoryIndex::build(&history);
        for path in paths(&history) {
            let indexed = index.entries(&history, &path, &names(), &when);
            let replayed = entries(&history, &path, &names(), &when);
            match (indexed, replayed) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "seed {seed}, {path:?}"),
                (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
                (a, b) => panic!("seed {seed}, {path:?}: {a:?} against {b:?}"),
            }
        }
    }
}

#[test]
fn the_generated_histories_are_not_trivial() {
    let mut moves = 0;
    let mut reused = 0;
    let mut gone = 0;
    for seed in 1..=300u64 {
        let history = generate(seed, 60);
        let mut last: HashMap<EntryId, (EntryId, String)> = HashMap::new();
        for r in &history {
            match &r.body {
                Body::Live { name, .. } => {
                    if let Some((parent, old)) = last.get(&r.id)
                        && (*parent != r.parent || old != name)
                    {
                        moves += 1;
                    }
                    last.insert(r.id, (r.parent, name.clone()));
                }
                Body::Deleted => gone += 1,
                Body::Unreadable => {}
            }
        }
        let mut seen: HashMap<(EntryId, String), EntryId> = HashMap::new();
        for r in &history {
            if let Body::Live { name, .. } = &r.body
                && seen
                    .insert((r.parent, normalize(name)), r.id)
                    .is_some_and(|before| before != r.id)
            {
                reused += 1;
            }
        }
    }
    assert!(
        moves > 100 && reused > 100 && gone > 300,
        "{moves} {reused} {gone}"
    );
}

#[test]
fn a_filter_that_leaves_out_what_matters_is_found() {
    fn without_deletions(i: &HistoryIndex, h: &[Revision], p: &[String]) -> Vec<Revision> {
        let mut seen = i.file(h, p);
        seen.retain(|r| r.body != Body::Deleted);
        seen
    }
    fn without_the_parents(i: &HistoryIndex, h: &[Revision], p: &[String]) -> Vec<Revision> {
        // Only the entries on the way, none of the folders above a move's destination.
        let mut seen = i.file(h, p);
        let held: std::collections::HashSet<EntryId> = seen
            .iter()
            .filter(|r| !p.is_empty() && r.kind == EntryKind::File)
            .map(|r| r.id)
            .collect();
        seen.retain(|r| held.contains(&r.id));
        seen
    }
    for (name, picks) in [
        (
            "deletions",
            Picks {
                file: without_deletions,
                ..REAL
            },
        ),
        (
            "parents",
            Picks {
                file: without_the_parents,
                ..REAL
            },
        ),
    ] {
        let found = (1..=200u64).any(|seed| !differences(&generate(seed, 60), &picks).is_empty());
        assert!(found, "a filter without {name} was not found out");
    }
}

#[test]
fn the_counted_listing_is_the_scanning_one() {
    for seed in 1..=400u64 {
        let history = generate(seed, 20 + (seed as usize % 7) * 12);
        for path in paths(&history) {
            assert_eq!(
                items(&history, &path),
                items_scanning(&history, &path),
                "seed {seed}, {path:?}"
            );
        }
    }
}

/// A file with three versions in a history of 240,000 revisions: 500 folders of 480 files.
fn large() -> Vec<Revision> {
    let mut history = Vec::new();
    let (mut seq, mut n) = (0u64, 0usize);
    let revision = |seq, n, parent, kind: EntryKind, name: &str, rev| Revision {
        seq,
        id: entry_id(n),
        rev,
        parent,
        kind,
        saved_at: seq as i64,
        device: None,
        body: Body::Live {
            name: name.into(),
            mtime_ns: seq as i64,
            content: (kind == EntryKind::File).then(|| Content {
                size: seq,
                exec: false,
                chunks: vec![],
            }),
        },
    };
    for d in 0..500 {
        seq += 1;
        n += 1;
        let folder = entry_id(n);
        history.push(revision(
            seq,
            n,
            EntryId::ROOT,
            EntryKind::Dir,
            &format!("dir{d}"),
            1,
        ));
        for f in 0..480 {
            seq += 1;
            n += 1;
            history.push(revision(
                seq,
                n,
                folder,
                EntryKind::File,
                &format!("f{f}.jpg"),
                1,
            ));
            if d == 7 && f == 3 {
                for rev in 2..=3 {
                    seq += 1;
                    history.push(revision(seq, n, folder, EntryKind::File, "f3.jpg", rev));
                }
            }
        }
    }
    history
}

#[test]
fn a_lookup_in_a_large_history_looks_at_a_few_revisions() {
    let history = large();
    assert!(history.len() > 240_000);
    let index = HistoryIndex::build(&history);
    let file = vec!["dir7".to_owned(), "f3.jpg".to_owned()];
    let seen = index.file(&history, &file);
    assert!(seen.len() < 100, "{} revisions", seen.len());
    assert_eq!(
        file_history(&seen, &file).unwrap().versions.len(),
        3,
        "and it still finds the three versions"
    );
    let folder = vec!["dir7".to_owned()];
    assert!(index.listing(&history, &folder).len() < 1_000);
    assert!(index.changes(&history, &folder).len() < 1_000);
    assert_eq!(index.items(&history, &folder).len(), 480);
}

#[test]
fn thirty_thousand_deletions_in_one_folder_are_listed_without_a_scan_for_each() {
    let mut history = Vec::new();
    for n in 0..30_000usize {
        history.push(Revision {
            seq: n as u64 + 1,
            id: entry_id(n + 1),
            rev: 1,
            parent: EntryId::ROOT,
            kind: EntryKind::File,
            saved_at: 0,
            device: None,
            body: Body::Live {
                name: format!("p{n}.jpg"),
                mtime_ns: 0,
                content: None,
            },
        });
    }
    for n in 0..30_000usize {
        history.push(Revision {
            seq: 30_001 + n as u64,
            id: entry_id(n + 1),
            rev: 2,
            parent: EntryId::ROOT,
            kind: EntryKind::File,
            saved_at: 0,
            device: None,
            body: Body::Deleted,
        });
    }
    // The scan took a second in a release build and the time grew with the square of the
    // count; this is generous for a debug build and still fails a scan for each name.
    let started = std::time::Instant::now();
    let listed = items(&history, &[]);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    assert_eq!(listed.len(), 30_000);
    assert!(listed.iter().all(|i: &Item| i.deleted));
}

/// Resident memory in kilobytes, on Linux.
fn resident_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmRSS:"))
                .and_then(|v| v.split_whitespace().next()?.parse().ok())
        })
        .unwrap_or(0)
}

/// What the index costs and what a lookup takes on 240,500 revisions: `cargo test --release
/// -p klenba-client --lib -- --ignored --nocapture bench`.
#[test]
#[ignore = "a measurement, not a check"]
fn bench_the_index_and_the_lookups() {
    use std::time::Instant;
    let history = large();
    let before = resident_kb();
    let started = Instant::now();
    let index = HistoryIndex::build(&history);
    println!(
        "{} revisions: index built in {:?}, about {} MB more memory",
        history.len(),
        started.elapsed(),
        resident_kb().saturating_sub(before) / 1024
    );
    let when = |t: i64| t.to_string();
    let time = |what: &str, f: &dyn Fn()| {
        let started = Instant::now();
        f();
        println!("{what}: {:?}", started.elapsed());
    };
    let root: Vec<String> = Vec::new();
    let folder = vec!["dir7".to_owned()];
    let file = vec!["dir7".to_owned(), "f3.jpg".to_owned()];
    time("list the top folder", &|| {
        index.items(&history, &root);
    });
    time("list a folder of 480 files", &|| {
        index.items(&history, &folder);
    });
    time("a file's versions", &|| {
        index.entries(&history, &file, &names(), &when).unwrap();
    });
    time("a folder's changes", &|| {
        index.entries(&history, &folder, &names(), &when).unwrap();
    });
    println!("for comparison, replaying:");
    time("list a folder of 480 files", &|| {
        items(&history, &folder);
    });
    time("a file's versions", &|| {
        entries(&history, &file, &names(), &when).unwrap();
    });
    time("a folder's changes", &|| {
        entries(&history, &folder, &names(), &when).unwrap();
    });
}
