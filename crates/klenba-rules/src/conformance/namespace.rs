//! The namespace suite: one namespace's entries, revisions, chunk records, sequence
//! counter and usage, and the sync and cleanup rules over them.

use super::*;

fn entry(id: u8, parent: EntryId, kind: EntryKind, tag: u8, seq: u64) -> EntryRow {
    EntryRow {
        entry_id: EntryId::from_bytes([id; 16]),
        parent_id: parent,
        kind,
        name_tag: NameTag::from_bytes([tag; 32]),
        rev: 1,
        deleted: false,
        seq,
    }
}

pub async fn an_empty_namespace_reads_empty<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    let mut tx = store.read_namespace(ns).await.unwrap();
    assert_eq!(tx.seq().await.unwrap(), 0);
    assert_eq!(tx.usage().await.unwrap(), 0);
    assert!(tx.changed_entries(0, 10).await.unwrap().is_empty());
    assert!(tx.revisions_since(0, 10).await.unwrap().is_empty());
    assert!(
        tx.chunk_sizes(&[ChunkId::from_bytes([1; 32])])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(tx.entry(EntryId::from_bytes([1; 16])).await.unwrap(), None);
}

pub async fn entries_revisions_and_chunks<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    let mut tx = store.write_namespace(ns).await.unwrap();
    assert_eq!(tx.next_seq().await.unwrap(), 1);
    assert_eq!(tx.next_seq().await.unwrap(), 2);
    assert_eq!(tx.seq().await.unwrap(), 2);

    let chunk = ChunkId::from_bytes([4; 32]);
    let name = BlobName::Suffix("a1".into());
    assert_eq!(tx.chunk_name(chunk).await.unwrap(), None);
    tx.insert_chunk(chunk, 100, 10, &name).await.unwrap();
    assert_eq!(tx.chunk_name(chunk).await.unwrap(), Some(name.clone()));
    tx.add_usage(100).await.unwrap();
    assert_eq!(tx.usage().await.unwrap(), 100);
    let sizes = tx
        .chunk_sizes(&[chunk, ChunkId::from_bytes([5; 32]), chunk])
        .await
        .unwrap();
    assert_eq!(sizes, HashMap::from([(chunk, 100)]));
    assert_eq!(
        tx.unreferenced_chunks(11).await.unwrap(),
        vec![(chunk, 100, name)]
    );
    assert!(tx.unreferenced_chunks(10).await.unwrap().is_empty());

    let folder = entry(1, EntryId::ROOT, EntryKind::Dir, 1, 1);
    let file = entry(2, folder.entry_id, EntryKind::File, 2, 2);
    tx.put_entry(&folder).await.unwrap();
    tx.put_entry(&file).await.unwrap();
    assert_eq!(tx.entry(file.entry_id).await.unwrap(), Some(file.clone()));
    assert!(tx.live_child_exists(folder.entry_id).await.unwrap());
    assert!(!tx.live_child_exists(file.entry_id).await.unwrap());
    assert!(
        tx.name_tag_taken(folder.entry_id, file.name_tag, None)
            .await
            .unwrap()
    );
    assert!(
        !tx.name_tag_taken(folder.entry_id, file.name_tag, Some(file.entry_id))
            .await
            .unwrap()
    );

    let revision = RevisionRow {
        entry_id: file.entry_id,
        rev: 1,
        seq: file.seq,
        parent_id: folder.entry_id,
        kind: EntryKind::File,
        name_tag: file.name_tag,
        deleted: false,
        encrypted_metadata: vec![1, 2, 3],
        device_id: Some(DeviceId::from_bytes([3; 16])),
        created_at: 20,
        chunks: vec![ChunkRef {
            id: chunk,
            encrypted_len: 100,
        }],
    };
    tx.insert_revision(&revision).await.unwrap();
    assert_eq!(
        tx.revision(file.entry_id, 1).await.unwrap(),
        Some(revision.clone())
    );
    assert_eq!(tx.revision(file.entry_id, 2).await.unwrap(), None);
    assert!(
        tx.unreferenced_chunks(1000).await.unwrap().is_empty(),
        "now referenced"
    );
    assert_eq!(tx.revisions_since(1, 10).await.unwrap(), vec![revision]);

    let changed = tx.changed_entries(1, 10).await.unwrap();
    assert_eq!(changed, vec![file.clone()]);
    assert_eq!(tx.changed_entries(0, 1).await.unwrap(), vec![folder]);

    tx.delete_chunk(chunk).await.unwrap();
    tx.add_usage(-100).await.unwrap();
    assert!(tx.chunk_sizes(&[chunk]).await.unwrap().is_empty());
    assert_eq!(tx.usage().await.unwrap(), 0);
    tx.add_usage(-5).await.unwrap();
    assert_eq!(tx.usage().await.unwrap(), 0, "never below zero");
    tx.commit().await.unwrap();
}

/// Chunk sizes and revisions read in batches: more than a batch at once, with IDs and
/// revisions that are not stored, and chunks kept in their order.
pub async fn batched_reads<S: FreshNamespace>(store: S) {
    use crate::store::BATCH;
    let ns = store.fresh_namespace(1).await;
    let mut tx = store.write_namespace(ns).await.unwrap();
    let chunk = |n: usize| {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&(n as u64 + 1).to_be_bytes());
        ChunkId::from_bytes(bytes)
    };
    let entry_id = |n: usize| {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&(n as u64 + 1).to_be_bytes());
        EntryId::from_bytes(bytes)
    };
    let stored = BATCH + 200;
    for n in 0..stored {
        tx.insert_chunk(chunk(n), n as u64 + 1, 10, &BlobName::Old)
            .await
            .unwrap();
    }
    let revisions = BATCH + 100;
    for n in 0..revisions {
        tx.insert_revision(&RevisionRow {
            entry_id: entry_id(n),
            rev: 1,
            seq: n as u64 + 1,
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: NameTag::from_bytes([(n % 251) as u8; 32]),
            deleted: false,
            encrypted_metadata: vec![1],
            device_id: None,
            created_at: 0,
            // Out of ID order, so an order by ID would show.
            chunks: [n + 1, n]
                .iter()
                .map(|&c| ChunkRef {
                    id: chunk(c),
                    encrypted_len: c as u32 + 1,
                })
                .collect(),
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let mut tx = store.read_namespace(ns).await.unwrap();
    let mut ids: Vec<ChunkId> = (0..stored + 5).map(chunk).collect();
    ids.push(chunk(3));
    let sizes = tx.chunk_sizes(&ids).await.unwrap();
    assert_eq!(sizes.len(), stored);
    assert_eq!(sizes[&chunk(BATCH + 7)], BATCH as u64 + 8);

    let mut keys: Vec<(EntryId, u64)> = (0..revisions).map(|n| (entry_id(n), 1)).collect();
    keys.push((entry_id(0), 2));
    keys.push((entry_id(revisions + 1), 1));
    let found = tx.revisions_for(&keys).await.unwrap();
    assert_eq!(found.len(), revisions);
    let last = &found[&(entry_id(revisions - 1), 1)];
    assert_eq!(last.seq, revisions as u64);
    assert_eq!(
        last.chunks.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![chunk(revisions), chunk(revisions - 1)]
    );
    assert!(tx.revisions_for(&[]).await.unwrap().is_empty());
}

pub async fn namespaces_are_separate<S: FreshNamespace>(store: S) {
    let (a, b) = (
        store.fresh_namespace(1).await,
        store.fresh_namespace(2).await,
    );
    let chunk = ChunkId::from_bytes([4; 32]);
    let mut tx = store.write_namespace(a).await.unwrap();
    let seq = tx.next_seq().await.unwrap();
    tx.put_entry(&entry(1, EntryId::ROOT, EntryKind::Dir, 1, seq))
        .await
        .unwrap();
    tx.insert_chunk(chunk, 10, 0, &BlobName::Old).await.unwrap();
    tx.add_usage(10).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.read_namespace(b).await.unwrap();
    assert_eq!(tx.seq().await.unwrap(), 0);
    assert_eq!(tx.usage().await.unwrap(), 0);
    assert_eq!(tx.entry(EntryId::from_bytes([1; 16])).await.unwrap(), None);
    assert!(tx.chunk_sizes(&[chunk]).await.unwrap().is_empty());
    assert_eq!(tx.chunk_name(chunk).await.unwrap(), None);
    assert!(
        !tx.name_tag_taken(EntryId::ROOT, NameTag::from_bytes([1; 32]), None)
            .await
            .unwrap()
    );
}

pub async fn writes_are_serialized<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    // Many writers each read the counter, then increment it. Serialized writers
    // never lose an increment.
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            let mut tx = store.write_namespace(ns).await.unwrap();
            let before = tx.seq().await.unwrap();
            tokio::task::yield_now().await;
            let after = tx.next_seq().await.unwrap();
            assert_eq!(after, before + 1);
            tx.commit().await.unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(
        store.read_namespace(ns).await.unwrap().seq().await.unwrap(),
        20
    );
}

pub async fn reads_see_one_snapshot<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    let mut read = store.read_namespace(ns).await.unwrap();
    assert_eq!(read.seq().await.unwrap(), 0);
    let mut tx = store.write_namespace(ns).await.unwrap();
    tx.next_seq().await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        read.seq().await.unwrap(),
        0,
        "still the snapshot it began with"
    );
    drop(read);
    let mut read = store.read_namespace(ns).await.unwrap();
    assert_eq!(read.seq().await.unwrap(), 1);
}

pub async fn uncommitted_writes_roll_back<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    let mut tx = store.write_namespace(ns).await.unwrap();
    tx.next_seq().await.unwrap();
    tx.add_usage(10).await.unwrap();
    drop(tx);
    let mut read = store.read_namespace(ns).await.unwrap();
    assert_eq!(
        (read.seq().await.unwrap(), read.usage().await.unwrap()),
        (0, 0)
    );
}

// ---- The namespace service: sync rules (namespace-sync spec) ---------------------------

use klenba_protocol::{ChunkRef as WireChunk, ConflictCode, Op, OpResult};

use super::MemoryBlobs;
use crate::blob::BlobStore;
use crate::namespace::{Namespace, QuotaLimit, RecordOutcome, UNCOMMITTED_TTL_SECS};
use crate::notify::LocalNotifier;

const DEVICE: DeviceId = DeviceId::from_bytes([0xdd; 16]);

/// A namespace behind the service, with its bytes in memory.
struct Fixture<S: FreshNamespace> {
    store: S,
    ns: NamespaceId,
    blobs: MemoryBlobs,
    namespace: Namespace<S, MemoryBlobs, LocalNotifier>,
}

impl<S: FreshNamespace> Fixture<S> {
    async fn new(store: S) -> Fixture<S> {
        let ns = store.fresh_namespace(1).await;
        let blobs = MemoryBlobs::default();
        Fixture {
            namespace: Namespace::new(store.clone(), blobs.clone(), LocalNotifier::default(), ns),
            store,
            ns,
            blobs,
        }
    }

    async fn commit(&self, ops: Vec<Op>) -> Vec<OpResult> {
        self.namespace.commit(DEVICE, &ops, 1000).await.unwrap()
    }

    async fn one(&self, op: Op) -> OpResult {
        self.commit(vec![op]).await.remove(0)
    }

    /// A chunk record with no bytes behind it: enough for the sync rules.
    async fn store_chunk(&self, id: ChunkId, size: u64, created_at: i64) {
        self.store_chunk_named(id, size, created_at, &BlobName::Old)
            .await;
    }

    async fn store_chunk_named(&self, id: ChunkId, size: u64, created_at: i64, name: &BlobName) {
        let outcome = self
            .namespace
            .record_chunk(id, size, name, created_at, None)
            .await
            .unwrap();
        assert_eq!(outcome, RecordOutcome::Recorded);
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

pub async fn operations_and_revisions<S: FreshNamespace>(store: S) {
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

    let mut tx = f.store.read_namespace(f.ns).await.unwrap();
    let state = crate::namespace::entry_state(&mut tx, id(2))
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
            tx.revision(id(2), rev).await.unwrap().is_some(),
            "rev {rev}"
        );
    }
    assert_eq!(
        tx.revision(id(2), 2)
            .await
            .unwrap()
            .unwrap()
            .encrypted_metadata,
        vec![2, 1]
    );
}

pub async fn revision_conflicts<S: FreshNamespace>(store: S) {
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

pub async fn tree_rules<S: FreshNamespace>(store: S) {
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

/// The root always exists: creating an entry with its ID fails, as a folder or a file,
/// and the changes feed never carries one.
pub async fn the_root_cannot_be_created<S: FreshNamespace>(store: S) {
    let f = Fixture::new(store).await;
    for kind in [EntryKind::Dir, EntryKind::File] {
        let root = Op::Create {
            entry_id: EntryId::ROOT,
            parent_id: EntryId::ROOT,
            kind,
            name_tag: tag(1),
            encrypted_metadata: vec![0],
            chunks: vec![],
        };
        assert_eq!(conflict(&f.one(root).await), ConflictCode::Exists);
    }
    ok(&f.one(dir(1, EntryId::ROOT, 1)).await);
    let page = f.namespace.changes(0, None).await.unwrap();
    assert_eq!(page.entries.len(), 1);
    assert!(page.entries.iter().all(|e| e.entry_id != EntryId::ROOT));
}

/// A live entry whose current revision is not stored is a damaged store: moving it is an
/// error, not an empty file.
pub async fn a_move_without_its_revision_is_an_error<S: FreshNamespace>(store: S) {
    let f = Fixture::new(store).await;
    let mut tx = f.store.write_namespace(f.ns).await.unwrap();
    tx.put_entry(&EntryRow {
        entry_id: id(1),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: tag(1),
        rev: 1,
        deleted: false,
        seq: 1,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let moved = f
        .namespace
        .commit(DEVICE, &[mv(1, 1, EntryKind::File, EntryId::ROOT, 2)], 1000)
        .await;
    assert!(moved.is_err(), "{moved:?}");
}

/// Too many operations, too much metadata or too many chunks in one: the whole commit is
/// refused, and nothing is applied.
pub async fn commit_limits<S: FreshNamespace>(store: S) {
    use klenba_protocol::limits::{MAX_CHUNKS_PER_OP, MAX_ENCRYPTED_METADATA, MAX_OPS_PER_COMMIT};
    let f = Fixture::new(store).await;
    let too_many: Vec<Op> = (0..=MAX_OPS_PER_COMMIT)
        .map(|n| dir((n % 250) as u8 + 1, EntryId::ROOT, (n % 250) as u8 + 1))
        .collect();
    let mut too_big = file(1, EntryId::ROOT, 1);
    if let Op::Create {
        encrypted_metadata, ..
    } = &mut too_big
    {
        *encrypted_metadata = vec![0; MAX_ENCRYPTED_METADATA + 1];
    }
    let mut too_long = file(2, EntryId::ROOT, 2);
    if let Op::Create { chunks, .. } = &mut too_long {
        *chunks = vec![
            WireChunk {
                id: ChunkId::from_bytes([1; 32]),
                len: 10,
            };
            MAX_CHUNKS_PER_OP + 1
        ];
    }
    for ops in [
        too_many,
        vec![dir(3, EntryId::ROOT, 3), too_big],
        vec![too_long],
    ] {
        let err = f.namespace.commit(DEVICE, &ops, 1000).await.unwrap_err();
        assert_eq!(err.code, klenba_protocol::ErrorCode::Malformed);
    }
    assert_eq!(f.namespace.seq().await.unwrap(), 0, "nothing applied");
    let mut at_the_limit = file(4, EntryId::ROOT, 4);
    if let Op::Create {
        encrypted_metadata, ..
    } = &mut at_the_limit
    {
        *encrypted_metadata = vec![0; MAX_ENCRYPTED_METADATA];
    }
    ok(&f.one(at_the_limit).await);
}

pub async fn chunk_references<S: FreshNamespace>(store: S) {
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
    let mut tx = f.store.read_namespace(f.ns).await.unwrap();
    assert_eq!(
        tx.revision(id(1), 3).await.unwrap().unwrap().chunks.len(),
        2
    );
}

pub async fn one_conflict_does_not_sink_the_batch<S: FreshNamespace>(store: S) {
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

pub async fn edit_beats_delete<S: FreshNamespace>(store: S) {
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
    let mut tx = f.store.read_namespace(f.ns).await.unwrap();
    assert!(!tx.entry(id(1)).await.unwrap().unwrap().deleted);
    assert!(!tx.entry(id(4)).await.unwrap().unwrap().deleted);
}

pub async fn racing_commits<S: FreshNamespace>(store: S) {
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

pub async fn changes_feed<S: FreshNamespace>(store: S) {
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
        let page = f.namespace.changes(cursor, None).await.unwrap();
        pages.push((page.entries.len(), page.more));
        cursor = page.cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(pages, vec![(1000, true), (1000, true), (500, false)]);
    assert_eq!(cursor, 2500);

    // An entry changed five times while a client was away comes back once, current.
    let target = f.namespace.changes(0, Some(1)).await.unwrap().entries[0].entry_id;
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
    let page = f.namespace.changes(cursor, None).await.unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!((page.entries[0].rev, page.entries[0].deleted), (6, true));

    // Nothing new: nothing back, same cursor.
    let unchanged = f.namespace.changes(page.cursor, None).await.unwrap();
    assert!(unchanged.entries.is_empty() && !unchanged.more);
    assert_eq!(unchanged.cursor, page.cursor);
}

// ---- Revision feed (namespace-sync spec) -----------------------------------------------

pub async fn revision_feed<S: FreshNamespace>(store: S) {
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

    let mut tx = f.store.read_namespace(f.ns).await.unwrap();
    let all = tx.revisions_since(0, 1000).await.unwrap();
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
        let page = tx.revisions_since(since, 2).await.unwrap();
        let Some(last) = page.last() else { break };
        since = last.seq;
        pages.push(page.iter().map(|r| r.seq).collect::<Vec<_>>());
    }
    assert_eq!(pages, vec![vec![1, 2], vec![3, 4], vec![5]]);
    assert!(tx.revisions_since(5, 1000).await.unwrap().is_empty());
}

// ---- Recording chunks (chunk-storage spec) ---------------------------------------------

pub async fn recording_chunks<S: FreshNamespace>(store: S) {
    let f = Fixture::new(store).await;
    let ns = &f.namespace;
    let chunk = |n: u8| ChunkId::from_bytes([n; 32]);
    let name = |n: &str| BlobName::Suffix(n.into());
    let limit = |quota, used_elsewhere| {
        Some(QuotaLimit {
            quota,
            used_elsewhere,
        })
    };

    assert_eq!(
        ns.record_chunk(chunk(1), 100, &name("a1"), 5, None)
            .await
            .unwrap(),
        RecordOutcome::Recorded
    );
    assert_eq!(ns.chunk_name(chunk(1)).await.unwrap(), Some(name("a1")));
    assert_eq!(ns.usage().await.unwrap(), 100);
    // Another upload of the same chunk: the first stays, and counts once.
    assert_eq!(
        ns.record_chunk(chunk(1), 100, &name("b2"), 6, None)
            .await
            .unwrap(),
        RecordOutcome::AlreadyStored
    );
    assert_eq!(ns.chunk_name(chunk(1)).await.unwrap(), Some(name("a1")));
    assert_eq!(ns.usage().await.unwrap(), 100);

    // Up to the quota exactly, and not a byte over.
    assert_eq!(
        ns.record_chunk(chunk(2), 50, &name("c3"), 7, limit(150, 0))
            .await
            .unwrap(),
        RecordOutcome::Recorded
    );
    assert_eq!(
        ns.record_chunk(chunk(3), 1, &name("d4"), 8, limit(150, 0))
            .await
            .unwrap(),
        RecordOutcome::OverQuota
    );
    assert_eq!(
        ns.chunk_name(chunk(3)).await.unwrap(),
        None,
        "nothing recorded"
    );
    // The owner's other namespaces count too.
    assert_eq!(
        ns.record_chunk(chunk(3), 10, &name("d4"), 8, limit(200, 45))
            .await
            .unwrap(),
        RecordOutcome::OverQuota
    );
    assert_eq!(
        ns.record_chunk(chunk(3), 10, &name("d4"), 8, limit(200, 40))
            .await
            .unwrap(),
        RecordOutcome::Recorded
    );
    assert_eq!(ns.usage().await.unwrap(), 160);

    assert_eq!(
        ns.missing(&[chunk(9), chunk(1), chunk(8), chunk(9), chunk(3), chunk(8)])
            .await
            .unwrap(),
        vec![chunk(9), chunk(8)],
        "each missing chunk once, in the order first asked for"
    );
}

// ---- Chunk cleanup (chunk-storage spec) ------------------------------------------------

pub async fn cleanup_of_uncommitted_chunks<S: FreshNamespace>(store: S) {
    let f = Fixture::new(store).await;
    let blobs = &f.blobs;
    let abandoned = ChunkId::from_bytes([1; 32]);
    let committed = ChunkId::from_bytes([2; 32]);
    let mut names = Vec::new();
    for (n, chunk) in [(1, abandoned), (2, committed)] {
        let name = blobs.put(f.ns, chunk, vec![n; 10].into()).await.unwrap();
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
        f.namespace.cleanup(UNCOMMITTED_TTL_SECS - 1).await.unwrap(),
        0,
        "too recent"
    );
    assert_eq!(
        f.namespace.cleanup(UNCOMMITTED_TTL_SECS + 1).await.unwrap(),
        1
    );
    let mut tx = f.store.read_namespace(f.ns).await.unwrap();
    let left = tx.chunk_sizes(&[abandoned, committed]).await.unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), vec![&committed]);
    assert_eq!(tx.usage().await.unwrap(), 10);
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

pub async fn cleanup_racing_a_commit<S: FreshNamespace>(store: S) {
    let f = std::sync::Arc::new(Fixture::new(store).await);
    let blobs = &f.blobs;
    for n in 1..=30u8 {
        let chunk = ChunkId::from_bytes([n; 32]);
        let name = blobs.put(f.ns, chunk, vec![n; 10].into()).await.unwrap();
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
            let namespace = f.namespace.clone();
            tokio::spawn(async move { namespace.cleanup(UNCOMMITTED_TTL_SECS + 1).await.unwrap() })
        };
        let result = committer.await.unwrap();
        cleaner.await.unwrap();
        match result {
            OpResult::Ok { .. } => {
                let mut tx = f.store.read_namespace(f.ns).await.unwrap();
                assert_eq!(
                    tx.chunk_sizes(&[chunk]).await.unwrap().len(),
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

pub async fn sweeping_leftovers<S: FreshNamespace>(store: S) {
    use crate::namespace::LEFTOVER_AGE_SECS;

    let f = Fixture::new(store).await;
    let now = super::now();
    let elsewhere = NamespaceId::from_bytes([0xee; 16]);
    let (recorded, leftover) = (ChunkId::from_bytes([1; 32]), ChunkId::from_bytes([2; 32]));
    let kept = f
        .blobs
        .put(f.ns, recorded, vec![1; 10].into())
        .await
        .unwrap();
    f.store_chunk_named(recorded, 10, now, &kept).await;
    // An upload interrupted after storing its bytes, and one in another namespace.
    let left = f
        .blobs
        .put(f.ns, leftover, vec![2; 10].into())
        .await
        .unwrap();
    let theirs = f
        .blobs
        .put(elsewhere, leftover, vec![3; 10].into())
        .await
        .unwrap();

    assert_eq!(f.namespace.sweep(now).await.unwrap(), 0, "too young");
    let later = now + LEFTOVER_AGE_SECS + 60;
    assert_eq!(f.namespace.sweep(later).await.unwrap(), 1);
    assert!(f.blobs.get(f.ns, leftover, &left).await.unwrap().is_none());
    assert!(
        f.blobs.get(f.ns, recorded, &kept).await.unwrap().is_some(),
        "recorded bytes are never swept"
    );
    assert!(
        f.blobs
            .get(elsewhere, leftover, &theirs)
            .await
            .unwrap()
            .is_some(),
        "only this namespace's bytes"
    );
}

pub async fn purging_empties_a_namespace<S: FreshNamespace>(store: S) {
    let ns = store.fresh_namespace(1).await;
    let chunk = ChunkId::from_bytes([4; 32]);
    let mut tx = store.write_namespace(ns).await.unwrap();
    let seq = tx.next_seq().await.unwrap();
    let file = entry(2, EntryId::ROOT, EntryKind::File, 2, seq);
    tx.insert_chunk(chunk, 100, 10, &BlobName::Suffix("a1".into()))
        .await
        .unwrap();
    tx.add_usage(100).await.unwrap();
    tx.put_entry(&file).await.unwrap();
    tx.insert_revision(&RevisionRow {
        entry_id: file.entry_id,
        rev: 1,
        seq,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: file.name_tag,
        deleted: false,
        encrypted_metadata: vec![1],
        device_id: None,
        created_at: 20,
        chunks: vec![ChunkRef {
            id: chunk,
            encrypted_len: 100,
        }],
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    for _ in 0..2 {
        let mut tx = store.write_namespace(ns).await.unwrap();
        tx.purge().await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = store.read_namespace(ns).await.unwrap();
        assert_eq!(tx.seq().await.unwrap(), 0);
        assert_eq!(tx.usage().await.unwrap(), 0);
        assert!(tx.changed_entries(0, 10).await.unwrap().is_empty());
        assert!(tx.revisions_since(0, 10).await.unwrap().is_empty());
        assert!(tx.chunk_sizes(&[chunk]).await.unwrap().is_empty());
        assert_eq!(tx.entry(EntryId::from_bytes([2; 16])).await.unwrap(), None);
    }
}
