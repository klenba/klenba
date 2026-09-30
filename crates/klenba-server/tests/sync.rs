//! Chunks, commits, the changes feed and long-poll over real HTTP
//! (the `chunk-storage` and `namespace-sync` specs).

mod common;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use common::{ServerExt, TestServer};
use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};
use klenba_protocol::limits::{MAX_CHUNK_BODY, MAX_ENCRYPTED_METADATA};
use klenba_protocol::*;
use tokio::io::AsyncWriteExt;

fn status(e: &klenba_client::api::ApiError) -> u16 {
    e.status().expect("an HTTP error status")
}

fn pseudo_random(len: usize, mut state: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn file_op(entry: EntryId, name: u8, chunks: &[(ChunkId, Vec<u8>)]) -> Op {
    Op::Create {
        entry_id: entry,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([name; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: chunks
            .iter()
            .map(|(id, e)| ChunkRef {
                id: *id,
                len: e.len() as u32,
            })
            .collect(),
    }
}

// ---- 7.1 Chunk upload and download ---------------------------------------------------------

#[tokio::test]
async fn upload_resume_download_and_write_once() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let chunks = bob.encrypt_file(&pseudo_random(24 * 1024 * 1024, 1));
    assert!(chunks.len() >= 3, "{} chunks", chunks.len());
    let ids: Vec<ChunkId> = chunks.iter().map(|(id, _)| *id).collect();

    // Upload all but the last two, as if the connection dropped.
    let cut = chunks.len() - 2;
    for (id, envelope) in &chunks[..cut] {
        bob.client
            .upload_chunk(ns, *id, envelope.clone())
            .await
            .unwrap();
    }
    assert_eq!(
        bob.client.missing_chunks(ns, &ids).await.unwrap(),
        ids[cut..].to_vec()
    );
    for (id, envelope) in &chunks[cut..] {
        bob.client
            .upload_chunk(ns, *id, envelope.clone())
            .await
            .unwrap();
    }
    assert!(
        bob.client
            .missing_chunks(ns, &ids)
            .await
            .unwrap()
            .is_empty()
    );

    // Byte-for-byte download, and write-once.
    let (id, original) = &chunks[0];
    assert_eq!(&bob.client.download_chunk(ns, *id).await.unwrap(), original);
    let mut different = chunks[1].1.clone();
    different.truncate(100);
    bob.client.upload_chunk(ns, *id, different).await.unwrap();
    assert_eq!(&bob.client.download_chunk(ns, *id).await.unwrap(), original);

    // Usage is the total of stored envelopes, counted once.
    let total: u64 = chunks.iter().map(|(_, e)| e.len() as u64).sum();
    assert_eq!(bob.client.account().await.unwrap().usage_bytes, total);
    assert_eq!(
        status(
            &bob.client
                .download_chunk(ns, ChunkId::from_bytes([0; 32]))
                .await
                .unwrap_err()
        ),
        404
    );
}

#[tokio::test]
async fn bad_uploads_are_refused_and_store_nothing() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let (id, envelope) = bob.encrypt_file(b"small file").remove(0);

    let mut oversized = envelope.clone();
    oversized.resize(MAX_CHUNK_BODY + 1, 0);
    assert_eq!(
        status(
            &bob.client
                .upload_chunk(ns, id, oversized)
                .await
                .unwrap_err()
        ),
        413
    );
    assert_eq!(
        status(
            &bob.client
                .upload_chunk(ns, id, b"not an envelope at all".to_vec())
                .await
                .unwrap_err()
        ),
        400
    );
    let mut wrong_version = envelope.clone();
    wrong_version[0] = 2;
    assert_eq!(
        status(
            &bob.client
                .upload_chunk(ns, id, wrong_version)
                .await
                .unwrap_err()
        ),
        400
    );
    assert_eq!(
        bob.client.missing_chunks(ns, &[id]).await.unwrap(),
        vec![id]
    );
    assert_eq!(bob.client.account().await.unwrap().usage_bytes, 0);
}

#[tokio::test]
async fn an_interrupted_upload_stores_nothing() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let (id, envelope) = bob.encrypt_file(&pseudo_random(100_000, 2)).remove(0);
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let head = format!(
        "PUT /v1/namespaces/{}/chunks/{id} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        bob.namespace_id,
        bob.session.device_token,
        envelope.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
        .write_all(&envelope[..envelope.len() / 2])
        .await
        .unwrap();
    drop(stream);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        bob.client
            .missing_chunks(bob.namespace_id, &[id])
            .await
            .unwrap(),
        vec![id]
    );
}

#[tokio::test]
async fn quotas_refuse_uploads_that_would_exceed_them() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let chunks = bob.encrypt_file(&pseudo_random(12 * 1024 * 1024, 3));
    assert!(chunks.len() >= 2, "{} chunks", chunks.len());
    let (first, second) = (&chunks[0], &chunks[1]);
    let quota = first.1.len() as u64 + 10;
    klenba_server::admin::set_quota(&server.state.store, "bob", Some(quota))
        .await
        .unwrap();
    bob.client
        .upload_chunk(bob.namespace_id, first.0, first.1.clone())
        .await
        .unwrap();
    let err = bob
        .client
        .upload_chunk(bob.namespace_id, second.0, second.1.clone())
        .await
        .unwrap_err();
    assert_eq!(status(&err), 507);
    assert_eq!(err.code(), Some(ErrorCode::OverQuota));
    let account = bob.client.account().await.unwrap();
    assert_eq!(
        (account.usage_bytes, account.quota_bytes),
        (first.1.len() as u64, Some(quota))
    );
}

#[tokio::test]
async fn the_quota_is_the_namespace_owners() {
    use klenba_server::store::{AccountStore, AccountTx};

    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let alice = server.signup("alice", "pw").await;
    // Bob's namespace mounted for Alice too, as a shared folder would be, and a second
    // namespace of Bob's own.
    let extra = NamespaceId::random();
    let mut tx = server.state.store.write_accounts().await.unwrap();
    tx.insert_mount(alice.user_id, bob.namespace_id, "/bob")
        .await
        .unwrap();
    tx.insert_namespace(extra, bob.user_id).await.unwrap();
    tx.insert_mount(bob.user_id, extra, "/extra").await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let chunks = bob.encrypt_file(&pseudo_random(12 * 1024 * 1024, 4));
    assert!(chunks.len() >= 3, "{} chunks", chunks.len());
    let size = |n: usize| chunks[n].1.len() as u64;
    let quota = size(0) + size(1) + 10;
    klenba_server::admin::set_quota(&server.state.store, "bob", Some(quota))
        .await
        .unwrap();
    // Bob's other namespace counts against the same quota.
    bob.client
        .upload_chunk(extra, chunks[0].0, chunks[0].1.clone())
        .await
        .unwrap();
    // Alice has no quota, but uploading into Bob's namespace counts against his.
    alice
        .client
        .upload_chunk(bob.namespace_id, chunks[1].0, chunks[1].1.clone())
        .await
        .unwrap();
    let err = alice
        .client
        .upload_chunk(bob.namespace_id, chunks[2].0, chunks[2].1.clone())
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::OverQuota));

    let bobs = bob.client.account().await.unwrap();
    assert_eq!(
        bobs.usage_bytes,
        size(0) + size(1),
        "both of his namespaces"
    );
    let alices = alice.client.account().await.unwrap();
    assert_eq!((alices.usage_bytes, alices.quota_bytes), (0, None));
    // In her own namespace the same chunk is no one else's business.
    alice
        .client
        .upload_chunk(alice.namespace_id, chunks[2].0, chunks[2].1.clone())
        .await
        .unwrap();
}

#[tokio::test]
async fn chunks_are_per_namespace_and_other_namespaces_are_forbidden() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let alice = server.signup("alice", "pw").await;
    let (id, envelope) = bob.encrypt_file(b"bob's file").remove(0);
    bob.client
        .upload_chunk(bob.namespace_id, id, envelope.clone())
        .await
        .unwrap();
    // Alice checking the same ID in her own namespace: missing.
    assert_eq!(
        alice
            .client
            .missing_chunks(alice.namespace_id, &[id])
            .await
            .unwrap(),
        vec![id]
    );
    // Alice reaching into Bob's namespace: 403 everywhere.
    let bob_ns = bob.namespace_id;
    assert_eq!(
        status(
            &alice
                .client
                .missing_chunks(bob_ns, &[id])
                .await
                .unwrap_err()
        ),
        403
    );
    assert_eq!(
        status(
            &alice
                .client
                .upload_chunk(bob_ns, id, envelope)
                .await
                .unwrap_err()
        ),
        403
    );
    assert_eq!(
        status(&alice.client.download_chunk(bob_ns, id).await.unwrap_err()),
        403
    );
    assert_eq!(
        status(&alice.client.changes(bob_ns, 0, None).await.unwrap_err()),
        403
    );
    assert_eq!(
        status(&alice.client.revisions(bob_ns, 0, None).await.unwrap_err()),
        403
    );
    assert_eq!(
        status(&alice.client.commit(bob_ns, vec![]).await.unwrap_err()),
        403
    );
    let cursors = BTreeMap::from([(bob_ns, 0)]);
    assert_eq!(
        status(&alice.client.wait(cursors, Some(1)).await.unwrap_err()),
        403
    );
    // A namespace nobody has gets the same answer: nothing about Bob's is revealed.
    let nobodys = NamespaceId::random();
    let bobs = alice.client.changes(bob_ns, 0, None).await.unwrap_err();
    let made_up = alice.client.changes(nobodys, 0, None).await.unwrap_err();
    assert_eq!(status(&made_up), 403);
    assert_eq!(made_up.to_string(), bobs.to_string());
    assert_eq!(
        status(&alice.client.download_chunk(nobodys, id).await.unwrap_err()),
        403
    );
}

// ---- The revision feed over HTTP ------------------------------------------------------------

#[tokio::test]
async fn every_revision_over_http() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let v1 = bob.encrypt_file(&pseudo_random(1_000_000, 6));
    for (id, e) in &v1 {
        bob.client.upload_chunk(ns, *id, e.clone()).await.unwrap();
    }
    let entry = EntryId::random();
    bob.client
        .commit(ns, vec![file_op(entry, 1, &v1)])
        .await
        .unwrap();
    let update = Op::Update {
        entry_id: entry,
        base_rev: 1,
        kind: EntryKind::File,
        encrypted_metadata: vec![4],
        chunks: vec![],
    };
    let delete = Op::Delete {
        entry_id: entry,
        base_rev: 2,
    };
    bob.client.commit(ns, vec![update, delete]).await.unwrap();

    // Another device sees every version, the deleted file's first one whole.
    let desktop = server.login(&bob, "desktop").await;
    let feed = desktop.revisions(ns, 0, None).await.unwrap();
    assert_eq!((feed.cursor, feed.more), (3, false));
    assert_eq!(
        feed.revisions
            .iter()
            .map(|r| (r.entry_id, r.rev, r.seq, r.deleted))
            .collect::<Vec<_>>(),
        vec![
            (entry, 1, 1, false),
            (entry, 2, 2, false),
            (entry, 3, 3, true)
        ]
    );
    let first = &feed.revisions[0];
    assert_eq!(
        first.chunks.iter().map(|c| c.id).collect::<Vec<_>>(),
        v1.iter().map(|(id, _)| *id).collect::<Vec<_>>()
    );
    assert!(!first.encrypted_metadata.is_empty());
    assert_eq!(feed.revisions[1].encrypted_metadata, vec![4]);
    assert!(feed.revisions[2].encrypted_metadata.is_empty());
    assert!(
        feed.revisions
            .iter()
            .all(|r| r.device_id == Some(bob.session.device_id) && r.created_at > 0)
    );

    // One at a time, then nothing new.
    let mut seqs = Vec::new();
    let mut since = 0;
    loop {
        let page = desktop.revisions(ns, since, Some(1)).await.unwrap();
        seqs.extend(page.revisions.iter().map(|r| r.seq));
        since = page.cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(seqs, vec![1, 2, 3]);
    let nothing = desktop.revisions(ns, 3, None).await.unwrap();
    assert!(nothing.revisions.is_empty() && !nothing.more);
    assert_eq!(nothing.cursor, 3);
}

#[tokio::test]
async fn revisions_come_in_pages_of_a_thousand() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    for batch in 0..3u32 {
        let ops = (0..if batch < 2 { 1000 } else { 500 })
            .map(|i: u32| {
                let mut name = [0u8; 32];
                name[..4].copy_from_slice(&(batch * 1000 + i).to_be_bytes());
                Op::Create {
                    entry_id: EntryId::random(),
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::Dir,
                    name_tag: NameTag::from_bytes(name),
                    encrypted_metadata: vec![1],
                    chunks: vec![],
                }
            })
            .collect();
        bob.client.commit(ns, ops).await.unwrap();
    }
    let mut pages = Vec::new();
    let mut since = 0;
    loop {
        let page = bob.client.revisions(ns, since, None).await.unwrap();
        pages.push((page.revisions.len(), page.more));
        since = page.cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(pages, vec![(1000, true), (1000, true), (500, false)]);
}

// ---- 8.4 Commit and changes over HTTP -------------------------------------------------------

#[tokio::test]
async fn commit_and_pull_over_http() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let v1 = bob.encrypt_file(&pseudo_random(1_000_000, 4));
    for (id, e) in &v1 {
        bob.client.upload_chunk(ns, *id, e.clone()).await.unwrap();
    }
    let entry = EntryId::random();
    let results = bob
        .client
        .commit(ns, vec![file_op(entry, 1, &v1)])
        .await
        .unwrap();
    assert_eq!(results, vec![OpResult::Ok { rev: 1, seq: 1 }]);

    // New content, then a delete: the first version's chunks stay downloadable.
    let v2 = bob.encrypt_file(&pseudo_random(1_000_000, 5));
    for (id, e) in &v2 {
        bob.client.upload_chunk(ns, *id, e.clone()).await.unwrap();
    }
    let update = Op::Update {
        entry_id: entry,
        base_rev: 1,
        kind: EntryKind::File,
        encrypted_metadata: vec![4],
        chunks: v2
            .iter()
            .map(|(id, e)| ChunkRef {
                id: *id,
                len: e.len() as u32,
            })
            .collect(),
    };
    let delete = Op::Delete {
        entry_id: entry,
        base_rev: 2,
    };
    let results = bob.client.commit(ns, vec![update, delete]).await.unwrap();
    assert_eq!(
        results,
        vec![
            OpResult::Ok { rev: 2, seq: 2 },
            OpResult::Ok { rev: 3, seq: 3 }
        ]
    );
    assert_eq!(
        bob.client.download_chunk(ns, v1[0].0).await.unwrap(),
        v1[0].1
    );

    // A second device pulls the tombstone.
    let desktop = server.login(&bob, "desktop").await;
    let changes = desktop.changes(ns, 0, None).await.unwrap();
    assert_eq!(changes.cursor, 3);
    assert!(!changes.more);
    assert_eq!(changes.entries.len(), 1);
    assert!(changes.entries[0].deleted);

    // A conflict is a result, not an error.
    let stale = Op::Update {
        entry_id: entry,
        base_rev: 1,
        kind: EntryKind::File,
        encrypted_metadata: vec![],
        chunks: vec![],
    };
    match &desktop.commit(ns, vec![stale]).await.unwrap()[0] {
        OpResult::Conflict {
            code,
            current: Some(current),
        } => {
            assert_eq!(*code, ConflictCode::Deleted);
            assert_eq!(current.rev, 3);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn commit_limits() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let too_many: Vec<Op> = (0..1001)
        .map(|_| Op::Delete {
            entry_id: EntryId::random(),
            base_rev: 1,
        })
        .collect();
    assert_eq!(
        status(
            &bob.client
                .commit(bob.namespace_id, too_many)
                .await
                .unwrap_err()
        ),
        400
    );
    let mut big = file_op(EntryId::random(), 1, &[]);
    if let Op::Create {
        encrypted_metadata, ..
    } = &mut big
    {
        *encrypted_metadata = vec![0; MAX_ENCRYPTED_METADATA + 1];
    }
    assert_eq!(
        status(
            &bob.client
                .commit(bob.namespace_id, vec![big])
                .await
                .unwrap_err()
        ),
        400
    );
}

// ---- 8.5 Long-poll ----------------------------------------------------------------------------

#[tokio::test]
async fn wait_returns_at_once_when_already_behind() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    bob.client
        .commit(bob.namespace_id, vec![file_op(EntryId::random(), 1, &[])])
        .await
        .unwrap();
    let started = Instant::now();
    let changed = bob
        .client
        .wait(BTreeMap::from([(bob.namespace_id, 0)]), Some(30))
        .await
        .unwrap();
    assert_eq!(changed, vec![bob.namespace_id]);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn wait_is_woken_by_another_devices_commit() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let desktop = server.login(&bob, "desktop").await;
    let ns = bob.namespace_id;
    let waiter = tokio::spawn({
        let client = bob.client.clone();
        async move {
            let started = Instant::now();
            let changed = client
                .wait(BTreeMap::from([(ns, 0)]), Some(30))
                .await
                .unwrap();
            (changed, started.elapsed())
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    desktop
        .commit(ns, vec![file_op(EntryId::random(), 1, &[])])
        .await
        .unwrap();
    let (changed, elapsed) = waiter.await.unwrap();
    assert_eq!(changed, vec![ns]);
    assert!(
        elapsed < Duration::from_secs(5),
        "woken promptly, not at the timeout"
    );
}

#[tokio::test]
async fn wait_on_two_namespaces_is_woken_by_either() {
    use klenba_server::store::{AccountStore, AccountTx};

    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let desktop = server.login(&bob, "desktop").await;
    // A second namespace mounted for Bob, as a shared folder would be.
    let (home, extra) = (bob.namespace_id, NamespaceId::random());
    let mut tx = server.state.store.write_accounts().await.unwrap();
    tx.insert_namespace(extra, bob.user_id).await.unwrap();
    tx.insert_mount(bob.user_id, extra, "/extra").await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    for (n, target) in [(1u8, extra), (2, home)] {
        // Both up to date: the first round moves `extra` to 1, the second `home`.
        let cursors = BTreeMap::from([(home, 0), (extra, u64::from(n) - 1)]);
        let waiter = tokio::spawn({
            let client = bob.client.clone();
            async move {
                let started = Instant::now();
                let changed = client.wait(cursors, Some(30)).await.unwrap();
                (changed, started.elapsed())
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waiter.is_finished(), "nothing to report yet");
        desktop
            .commit(target, vec![file_op(EntryId::random(), n, &[])])
            .await
            .unwrap();
        let (changed, elapsed) = waiter.await.unwrap();
        assert_eq!(changed, vec![target]);
        assert!(
            elapsed < Duration::from_secs(5),
            "woken promptly, not at the timeout"
        );
    }
}

#[tokio::test]
async fn wait_times_out_with_nothing() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let started = Instant::now();
    let changed = bob
        .client
        .wait(BTreeMap::from([(bob.namespace_id, 0)]), Some(1))
        .await
        .unwrap();
    assert!(changed.is_empty());
    assert!(started.elapsed() >= Duration::from_secs(1));
}
