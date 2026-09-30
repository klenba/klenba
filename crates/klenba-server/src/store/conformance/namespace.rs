//! The conformance suite: behaviour every storage backend must show, written once
//! against the [`Store`] and [`StoreTx`] traits.
//!
//! Each case is a generic `async fn case<S: Store>(store: S)`. The `conformance!` list at
//! the bottom runs every case against every backend; a new backend adds itself to
//! `backends!` and is done when the whole suite passes.

use super::*;

/// A user with a root namespace mounted at `/`, as signup creates.
pub(crate) async fn user_with_namespace<S: Store>(store: &S, n: u8) -> (UserId, NamespaceId) {
    let user = UserRow {
        id: UserId::from_bytes([n; 16]),
        username: format!("user{n}"),
        disabled: false,
        quota_bytes: None,
        created_at: 0,
        password_verifier: [0; 32],
        recovery_verifier: [0; 32],
        bundle: Vec::new(),
        bundle_rev: 1,
    };
    let ns = NamespaceId::from_bytes([n.wrapping_add(100); 16]);
    let mut tx = store.begin_write(None).await.unwrap();
    tx.insert_user(&user).await.unwrap();
    tx.insert_namespace(ns, user.id).await.unwrap();
    tx.insert_mount(user.id, ns, "/").await.unwrap();
    tx.commit().await.unwrap();
    (user.id, ns)
}

async fn smoke<S: Store>(store: S) {
    let (user, ns) = user_with_namespace(&store, 1).await;
    let mut tx = store.begin_read().await.unwrap();
    tx.ping().await.unwrap();
    assert_eq!(tx.mounts(user).await.unwrap(), vec![(ns, "/".to_string())]);
    assert_eq!(tx.seq(ns).await.unwrap(), Some(0));
}

async fn writes_are_serialized<S: Store>(store: S) {
    let (_, ns) = user_with_namespace(&store, 1).await;
    // Many writers each read the counter, then increment it. Serialized writers
    // never lose an increment.
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            let mut tx = store.begin_write(Some(ns)).await.unwrap();
            let before = tx.seq(ns).await.unwrap().unwrap();
            tokio::task::yield_now().await;
            let after = tx.next_seq(ns).await.unwrap();
            assert_eq!(after, before + 1);
            tx.commit().await.unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(
        store.begin_read().await.unwrap().seq(ns).await.unwrap(),
        Some(20)
    );
}

// ---- Sync rules (namespace-sync spec) --------------------------------------------------

use klenba_core::metadata::EntryKind;
use klenba_protocol::{ChunkRef as WireChunk, ConflictCode, Op, OpResult};

use crate::blob::BlobName;
use crate::notify::LocalNotifier;
use crate::sync;

const DEVICE: DeviceId = DeviceId::from_bytes([0xdd; 16]);

struct Fixture<S: Store> {
    store: S,
    notifier: LocalNotifier,
    user: UserRow,
    ns: NamespaceId,
}

impl<S: Store> Fixture<S> {
    async fn new(store: S) -> Fixture<S> {
        let (user_id, ns) = user_with_namespace(&store, 1).await;
        let user = store
            .begin_read()
            .await
            .unwrap()
            .user(user_id)
            .await
            .unwrap()
            .unwrap();
        Fixture {
            store,
            notifier: LocalNotifier::default(),
            user,
            ns,
        }
    }

    async fn commit(&self, ops: Vec<Op>) -> Vec<OpResult> {
        sync::commit(
            &self.store,
            &self.notifier,
            &self.user,
            DEVICE,
            self.ns,
            &ops,
            1000,
        )
        .await
        .unwrap()
    }

    async fn one(&self, op: Op) -> OpResult {
        self.commit(vec![op]).await.remove(0)
    }

    /// A chunk row with no bytes behind it: enough for the sync rules.
    async fn store_chunk(&self, id: ChunkId, size: u64, created_at: i64) {
        self.store_chunk_named(id, size, created_at, &BlobName::Old)
            .await;
    }

    async fn store_chunk_named(&self, id: ChunkId, size: u64, created_at: i64, name: &BlobName) {
        let mut tx = self.store.begin_write(Some(self.ns)).await.unwrap();
        tx.insert_chunk(self.ns, id, size, created_at, name)
            .await
            .unwrap();
        tx.add_usage(self.ns, size as i64).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn id(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}

fn tag(n: u8) -> NameTag {
    NameTag::from_bytes([n; 32])
}

fn create(entry: u8, parent: EntryId, kind: EntryKind, name: u8) -> Op {
    Op::Create {
        entry_id: id(entry),
        parent_id: parent,
        kind,
        name_tag: tag(name),
        encrypted_metadata: vec![entry],
        chunks: vec![],
    }
}

fn dir(entry: u8, parent: EntryId, name: u8) -> Op {
    create(entry, parent, EntryKind::Dir, name)
}

fn file(entry: u8, parent: EntryId, name: u8) -> Op {
    create(entry, parent, EntryKind::File, name)
}

fn update(entry: u8, base_rev: u64, kind: EntryKind, chunks: Vec<WireChunk>) -> Op {
    Op::Update {
        entry_id: id(entry),
        base_rev,
        kind,
        encrypted_metadata: vec![entry, base_rev as u8],
        chunks,
    }
}

fn mv(entry: u8, base_rev: u64, kind: EntryKind, parent: EntryId, name: u8) -> Op {
    Op::Move {
        entry_id: id(entry),
        base_rev,
        kind,
        parent_id: parent,
        name_tag: tag(name),
        encrypted_metadata: vec![entry],
    }
}

fn delete(entry: u8, base_rev: u64) -> Op {
    Op::Delete {
        entry_id: id(entry),
        base_rev,
    }
}

fn conflict(result: &OpResult) -> ConflictCode {
    match result {
        OpResult::Conflict { code, .. } => *code,
        OpResult::Ok { .. } => panic!("expected a conflict, got {result:?}"),
    }
}

fn ok(result: &OpResult) -> (u64, u64) {
    match result {
        OpResult::Ok { rev, seq } => (*rev, *seq),
        OpResult::Conflict { code, .. } => panic!("expected success, got {code:?}"),
    }
}

async fn operations_and_revisions<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    let results = f
        .commit(vec![
            dir(1, EntryId::ROOT, 1),
            file(2, id(1), 2),
            file(3, id(1), 3),
        ])
        .await;
    assert_eq!(
        results.iter().map(ok).collect::<Vec<_>>(),
        vec![(1, 1), (1, 2), (1, 3)]
    );
    assert_eq!(
        ok(&f.one(update(2, 1, EntryKind::File, vec![])).await),
        (2, 4)
    );
    assert_eq!(
        ok(&f.one(mv(2, 2, EntryKind::File, EntryId::ROOT, 9)).await),
        (3, 5)
    );
    assert_eq!(ok(&f.one(delete(2, 3)).await), (4, 6));

    let mut tx = f.store.begin_read().await.unwrap();
    let state = sync::entry_state(&mut tx, f.ns, id(2))
        .await
        .unwrap()
        .unwrap();
    assert!(state.deleted);
    assert_eq!(
        (state.rev, state.parent_id, state.name_tag),
        (4, EntryId::ROOT, tag(9))
    );
    assert!(state.encrypted_metadata.is_empty());
    // Every revision is kept.
    for rev in 1..=4 {
        assert!(
            tx.revision(f.ns, id(2), rev).await.unwrap().is_some(),
            "rev {rev}"
        );
    }
    assert_eq!(
        tx.revision(f.ns, id(2), 2)
            .await
            .unwrap()
            .unwrap()
            .encrypted_metadata,
        vec![2, 1]
    );
}

async fn revision_conflicts<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    ok(&f.one(file(1, EntryId::ROOT, 1)).await);
    assert_eq!(
        conflict(&f.one(file(1, EntryId::ROOT, 2)).await),
        ConflictCode::Exists
    );
    assert_eq!(
        conflict(&f.one(update(7, 1, EntryKind::File, vec![])).await),
        ConflictCode::NotFound
    );
    let stale = f.one(update(1, 5, EntryKind::File, vec![])).await;
    assert_eq!(conflict(&stale), ConflictCode::Stale);
    match stale {
        OpResult::Conflict {
            current: Some(current),
            ..
        } => assert_eq!(current.rev, 1),
        other => panic!("{other:?}"),
    }
    ok(&f.one(delete(1, 1)).await);
    assert_eq!(
        conflict(&f.one(update(1, 2, EntryKind::File, vec![])).await),
        ConflictCode::Deleted
    );
    assert_eq!(
        conflict(&f.one(file(1, EntryId::ROOT, 1)).await),
        ConflictCode::Exists,
        "ids are never reused"
    );
}

async fn tree_rules<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    ok(&f.one(dir(1, EntryId::ROOT, 1)).await);
    ok(&f.one(dir(2, id(1), 2)).await);
    ok(&f.one(file(3, id(1), 3)).await);

    assert_eq!(
        conflict(&f.one(file(4, id(99), 4)).await),
        ConflictCode::ParentMissing
    );
    assert_eq!(
        conflict(&f.one(file(4, id(3), 4)).await),
        ConflictCode::ParentNotFolder
    );
    assert_eq!(
        conflict(&f.one(file(4, id(1), 3)).await),
        ConflictCode::NameTaken
    );
    ok(&f.one(file(4, id(2), 3)).await); // same name, other folder
    assert_eq!(
        conflict(&f.one(mv(1, 1, EntryKind::Dir, id(2), 7)).await),
        ConflictCode::Cycle
    );
    assert_eq!(
        conflict(&f.one(mv(1, 1, EntryKind::Dir, id(1), 7)).await),
        ConflictCode::Cycle
    );
    assert_eq!(conflict(&f.one(delete(1, 1)).await), ConflictCode::NotEmpty);
    assert_eq!(
        conflict(&f.one(update(3, 1, EntryKind::Dir, vec![])).await),
        ConflictCode::KindChanged
    );
    assert_eq!(
        conflict(&f.one(mv(3, 1, EntryKind::Dir, id(1), 8)).await),
        ConflictCode::KindChanged
    );
    // Renaming in place keeps its own name tag free, and a move out frees the old name.
    ok(&f.one(mv(3, 1, EntryKind::File, id(1), 3)).await);
    ok(&f.one(mv(3, 2, EntryKind::File, EntryId::ROOT, 3)).await);
    ok(&f.one(file(5, id(1), 3)).await);
    // A deleted parent is missing.
    ok(&f.one(delete(4, 1)).await);
    ok(&f.one(delete(2, 1)).await);
    assert_eq!(
        conflict(&f.one(file(6, id(2), 6)).await),
        ConflictCode::ParentMissing
    );
}

async fn chunk_references<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    let stored = ChunkId::from_bytes([1; 32]);
    f.store_chunk(stored, 100, 0).await;
    let good = WireChunk {
        id: stored,
        len: 100,
    };
    let wrong_len = WireChunk {
        id: stored,
        len: 99,
    };
    let absent = WireChunk {
        id: ChunkId::from_bytes([2; 32]),
        len: 100,
    };

    ok(&f.one(file(1, EntryId::ROOT, 1)).await);
    ok(&f.one(update(1, 1, EntryKind::File, vec![good, good])).await);
    assert_eq!(
        conflict(&f.one(update(1, 2, EntryKind::File, vec![absent])).await),
        ConflictCode::MissingChunks
    );
    assert_eq!(
        conflict(&f.one(update(1, 2, EntryKind::File, vec![wrong_len])).await),
        ConflictCode::MissingChunks
    );
    let with_chunks = Op::Create {
        entry_id: id(2),
        parent_id: EntryId::ROOT,
        kind: EntryKind::Dir,
        name_tag: tag(2),
        encrypted_metadata: vec![],
        chunks: vec![good],
    };
    assert_eq!(
        conflict(&f.one(with_chunks).await),
        ConflictCode::FolderHasChunks
    );
    // A move keeps the file's content.
    ok(&f.one(mv(1, 2, EntryKind::File, EntryId::ROOT, 5)).await);
    let mut tx = f.store.begin_read().await.unwrap();
    assert_eq!(
        tx.revision(f.ns, id(1), 3)
            .await
            .unwrap()
            .unwrap()
            .chunks
            .len(),
        2
    );
}

async fn one_conflict_does_not_sink_the_batch<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    let creates: Vec<Op> = (1..=100).map(|n| file(n, EntryId::ROOT, n)).collect();
    f.commit(creates).await.iter().for_each(|r| {
        ok(r);
    });
    let updates: Vec<Op> = (1..=100)
        .map(|n| update(n, if n == 50 { 9 } else { 1 }, EntryKind::File, vec![]))
        .collect();
    let results = f.commit(updates).await;
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, OpResult::Ok { .. }))
            .count(),
        99
    );
    assert_eq!(conflict(&results[49]), ConflictCode::Stale);
}

async fn edit_beats_delete<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    f.commit(vec![
        dir(1, EntryId::ROOT, 1),
        file(2, id(1), 2),
        file(3, id(1), 3),
    ])
    .await;
    // Another device adds a file meanwhile...
    ok(&f.one(file(4, id(1), 4)).await);
    // ...while this one deletes the folder's children it knows about, then the folder.
    let results = f
        .commit(vec![delete(2, 1), delete(3, 1), delete(1, 1)])
        .await;
    ok(&results[0]);
    ok(&results[1]);
    assert_eq!(conflict(&results[2]), ConflictCode::NotEmpty);
    let mut tx = f.store.begin_read().await.unwrap();
    assert!(!tx.entry(f.ns, id(1)).await.unwrap().unwrap().deleted);
    assert!(!tx.entry(f.ns, id(4)).await.unwrap().unwrap().deleted);
}

async fn racing_commits<S: Store>(store: S) {
    let f = std::sync::Arc::new(Fixture::new(store).await);
    let mut tasks = Vec::new();
    for n in 1..=20u8 {
        let f = f.clone();
        tasks.push(tokio::spawn(async move {
            f.one(file(n, EntryId::ROOT, 42)).await
        }));
    }
    let mut results = Vec::new();
    for t in tasks {
        results.push(t.await.unwrap());
    }
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, OpResult::Ok { .. }))
            .count(),
        1
    );
    assert!(
        results
            .iter()
            .filter(|r| matches!(r, OpResult::Conflict { .. }))
            .all(|r| conflict(r) == ConflictCode::NameTaken)
    );

    ok(&f.one(file(100, EntryId::ROOT, 100)).await);
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let f = f.clone();
        tasks.push(tokio::spawn(async move {
            f.one(update(100, 1, EntryKind::File, vec![])).await
        }));
    }
    let mut oks = 0;
    for t in tasks {
        match t.await.unwrap() {
            OpResult::Ok { .. } => oks += 1,
            other => assert_eq!(conflict(&other), ConflictCode::Stale),
        }
    }
    assert_eq!(oks, 1, "exactly one of two devices editing one file wins");
}

async fn changes_feed<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    for batch in 0..3u32 {
        let ops: Vec<Op> = (0..if batch < 2 { 1000 } else { 500 })
            .map(|i: u32| {
                let n = batch * 1000 + i;
                let mut bytes = [0u8; 16];
                bytes[..4].copy_from_slice(&n.to_be_bytes());
                bytes[15] = 1;
                let mut name = [0u8; 32];
                name[..4].copy_from_slice(&n.to_be_bytes());
                Op::Create {
                    entry_id: EntryId::from_bytes(bytes),
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::File,
                    name_tag: NameTag::from_bytes(name),
                    encrypted_metadata: vec![],
                    chunks: vec![],
                }
            })
            .collect();
        f.commit(ops).await;
    }
    let mut pages = Vec::new();
    let mut cursor = 0;
    loop {
        let page = sync::changes(&f.store, &f.user, f.ns, cursor, None)
            .await
            .unwrap();
        pages.push((page.entries.len(), page.more));
        cursor = page.cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(pages, vec![(1000, true), (1000, true), (500, false)]);
    assert_eq!(cursor, 2500);

    // An entry changed five times while a client was away comes back once, current.
    let target = sync::changes(&f.store, &f.user, f.ns, 0, Some(1))
        .await
        .unwrap()
        .entries[0]
        .entry_id;
    let mut rev = 1;
    for _ in 0..4 {
        let op = Op::Update {
            entry_id: target,
            base_rev: rev,
            kind: EntryKind::File,
            encrypted_metadata: vec![],
            chunks: vec![],
        };
        rev = ok(&f.one(op).await).0;
    }
    ok(&f
        .one(Op::Delete {
            entry_id: target,
            base_rev: rev,
        })
        .await);
    let page = sync::changes(&f.store, &f.user, f.ns, cursor, None)
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!((page.entries[0].rev, page.entries[0].deleted), (6, true));

    // Nothing new: nothing back, same cursor.
    let unchanged = sync::changes(&f.store, &f.user, f.ns, page.cursor, None)
        .await
        .unwrap();
    assert!(unchanged.entries.is_empty() && !unchanged.more);
    assert_eq!(unchanged.cursor, page.cursor);
}

// ---- Revision feed (namespace-sync spec) -----------------------------------------------

async fn revision_feed<S: Store>(store: S) {
    let f = Fixture::new(store).await;
    let (a, b) = (ChunkId::from_bytes([1; 32]), ChunkId::from_bytes([2; 32]));
    f.store_chunk(a, 100, 0).await;
    f.store_chunk(b, 200, 0).await;
    let chunk = |id, len| WireChunk { id, len };

    ok(&f.one(dir(1, EntryId::ROOT, 1)).await);
    ok(&f.one(file(2, id(1), 2)).await);
    ok(&f
        .one(update(2, 1, EntryKind::File, vec![chunk(a, 100)]))
        .await);
    let both = vec![chunk(b, 200), chunk(a, 100)];
    ok(&f.one(update(2, 2, EntryKind::File, both)).await);
    ok(&f.one(delete(2, 3)).await);

    let mut tx = f.store.begin_read().await.unwrap();
    let all = tx.revisions_since(f.ns, 0, 1000).await.unwrap();
    assert_eq!(
        all.iter()
            .map(|r| (r.entry_id, r.rev, r.seq, r.deleted))
            .collect::<Vec<_>>(),
        vec![
            (id(1), 1, 1, false),
            (id(2), 1, 2, false),
            (id(2), 2, 3, false),
            (id(2), 3, 4, false),
            (id(2), 4, 5, true),
        ]
    );
    // A superseded revision keeps its own metadata and chunks.
    assert_eq!(all[2].encrypted_metadata, vec![2, 1]);
    assert_eq!(
        all[2].chunks.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![a]
    );
    // The deleted file's last version is whole, chunks in order; the deletion has none.
    assert_eq!(all[3].encrypted_metadata, vec![2, 2]);
    assert_eq!(
        all[3]
            .chunks
            .iter()
            .map(|c| (c.id, c.encrypted_len))
            .collect::<Vec<_>>(),
        vec![(b, 200), (a, 100)]
    );
    assert!(all[4].encrypted_metadata.is_empty() && all[4].chunks.is_empty());
    // Which device, and when.
    assert!(
        all.iter()
            .all(|r| r.device_id == Some(DEVICE) && r.created_at == 1000)
    );

    // Pages follow on from each other; past the end there is nothing.
    let mut pages = Vec::new();
    let mut since = 0;
    loop {
        let page = tx.revisions_since(f.ns, since, 2).await.unwrap();
        let Some(last) = page.last() else { break };
        since = last.seq;
        pages.push(page.iter().map(|r| r.seq).collect::<Vec<_>>());
    }
    assert_eq!(pages, vec![vec![1, 2], vec![3, 4], vec![5]]);
    assert!(tx.revisions_since(f.ns, 5, 1000).await.unwrap().is_empty());
}

// ---- Chunk cleanup (chunk-storage spec) ------------------------------------------------

async fn cleanup_of_uncommitted_chunks<S: Store>(store: S) {
    use crate::blob::{BlobStore, DiskBlobStore};
    use crate::chunks::{UNCOMMITTED_TTL_SECS, cleanup};

    let dir = tempfile::tempdir().unwrap();
    let blobs = DiskBlobStore::new(dir.path());
    let f = Fixture::new(store).await;
    let abandoned = ChunkId::from_bytes([1; 32]);
    let committed = ChunkId::from_bytes([2; 32]);
    let mut names = Vec::new();
    for (n, chunk) in [(1, abandoned), (2, committed)] {
        let name = blobs.put(f.ns, chunk, vec![n; 10]).await.unwrap();
        f.store_chunk_named(chunk, 10, 0, &name).await;
        names.push(name);
    }
    ok(&f.one(file(1, EntryId::ROOT, 1)).await);
    ok(&f
        .one(update(
            1,
            1,
            EntryKind::File,
            vec![WireChunk {
                id: committed,
                len: 10,
            }],
        ))
        .await);
    // Superseded and deleted: still committed, still kept.
    ok(&f.one(update(1, 2, EntryKind::File, vec![])).await);
    ok(&f.one(delete(1, 3)).await);

    assert_eq!(
        cleanup(&f.store, &blobs, UNCOMMITTED_TTL_SECS - 1)
            .await
            .unwrap(),
        0,
        "too recent"
    );
    assert_eq!(
        cleanup(&f.store, &blobs, UNCOMMITTED_TTL_SECS + 1)
            .await
            .unwrap(),
        1
    );
    let mut tx = f.store.begin_read().await.unwrap();
    let left = tx.chunk_sizes(f.ns, &[abandoned, committed]).await.unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), vec![&committed]);
    assert_eq!(tx.user_usage(f.user.id).await.unwrap(), 10);
    assert!(
        blobs
            .get(f.ns, abandoned, &names[0])
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        blobs
            .get(f.ns, committed, &names[1])
            .await
            .unwrap()
            .is_some()
    );
}

async fn cleanup_racing_a_commit<S: Store>(store: S) {
    use crate::blob::{BlobStore, DiskBlobStore};
    use crate::chunks::{UNCOMMITTED_TTL_SECS, cleanup};

    let dir = tempfile::tempdir().unwrap();
    let blobs = DiskBlobStore::new(dir.path());
    let f = std::sync::Arc::new(Fixture::new(store).await);
    for n in 1..=30u8 {
        let chunk = ChunkId::from_bytes([n; 32]);
        let name = blobs.put(f.ns, chunk, vec![n; 10]).await.unwrap();
        f.store_chunk_named(chunk, 10, 0, &name).await;
        ok(&f.one(file(n, EntryId::ROOT, n)).await);

        let committer = {
            let f = f.clone();
            tokio::spawn(async move {
                f.one(update(
                    n,
                    1,
                    EntryKind::File,
                    vec![WireChunk { id: chunk, len: 10 }],
                ))
                .await
            })
        };
        let cleaner = {
            let (store, blobs) = (f.store.clone(), blobs.clone());
            tokio::spawn(async move {
                cleanup(&store, &blobs, UNCOMMITTED_TTL_SECS + 1)
                    .await
                    .unwrap()
            })
        };
        let result = committer.await.unwrap();
        cleaner.await.unwrap();
        match result {
            OpResult::Ok { .. } => {
                let mut tx = f.store.begin_read().await.unwrap();
                assert_eq!(
                    tx.chunk_sizes(f.ns, &[chunk]).await.unwrap().len(),
                    1,
                    "committed chunk kept"
                );
                assert!(
                    blobs.get(f.ns, chunk, &name).await.unwrap().is_some(),
                    "committed chunk bytes kept"
                );
            }
            other => assert_eq!(conflict(&other), ConflictCode::MissingChunks),
        }
    }
}

/// Runs each case against every backend.
macro_rules! conformance {
    ($($case:ident),* $(,)?) => {
        mod sqlite {
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn $case() {
                    let (store, _dir) = crate::store::sqlite::tests::temp_store().await;
                    super::$case(store).await;
                }
            )*
        }
    };
}

conformance!(
    smoke,
    writes_are_serialized,
    operations_and_revisions,
    revision_conflicts,
    tree_rules,
    chunk_references,
    one_conflict_does_not_sink_the_batch,
    edit_beats_delete,
    racing_commits,
    changes_feed,
    revision_feed,
    cleanup_of_uncommitted_chunks,
    cleanup_racing_a_commit,
);
