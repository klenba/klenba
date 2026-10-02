//! Commits, the changes and revision feeds, and waiting for changes (the
//! `namespace-sync` spec).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};
use klenba_protocol::limits::{MAX_CHUNKS_PER_OP, MAX_ENCRYPTED_METADATA};
use klenba_protocol::*;

use crate::{Backend, file_op, pseudo_random, status};

pub async fn revisions_come_in_pages_of_a_thousand<B: Backend>(server: B) {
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

pub async fn commit_limits<B: Backend>(server: B) {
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
    let mut big = Op::Create {
        entry_id: EntryId::random(),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([1; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: vec![],
    };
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

    // One chunk over the limit is refused before any is looked up; at the limit, the
    // operation is applied and fails only because the chunks are not stored.
    let listing = |n: usize| Op::Create {
        entry_id: EntryId::random(),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([2; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: (0..n)
            .map(|i| ChunkRef {
                id: ChunkId::from_bytes(pseudo_random(32, i as u64 + 1).try_into().unwrap()),
                len: 100,
            })
            .collect(),
    };
    assert_eq!(
        status(
            &bob.client
                .commit(bob.namespace_id, vec![listing(MAX_CHUNKS_PER_OP + 1)])
                .await
                .unwrap_err()
        ),
        400
    );
    let results = bob
        .client
        .commit(bob.namespace_id, vec![listing(MAX_CHUNKS_PER_OP)])
        .await
        .unwrap();
    assert!(
        matches!(
            results.as_slice(),
            [OpResult::Conflict {
                code: ConflictCode::MissingChunks,
                ..
            }]
        ),
        "{results:?}"
    );
}

/// A feed's query that does not parse, or a `since` past any sequence value, is a JSON
/// 400 `malformed`, as every other bad request is.
pub async fn feed_queries_are_checked<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    for feed in ["changes", "revisions"] {
        for query in [
            "since=abc",
            "since=-1",
            "limit=many",
            "since=18446744073709551616",
            "since=9223372036854775808",
            "since=18446744073709551615",
        ] {
            let response = server
                .http()
                .get(format!(
                    "{}/v1/namespaces/{ns}/{feed}?{query}",
                    server.url()
                ))
                .bearer_auth(&bob.session.device_token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), 400, "{feed}?{query}");
            let body: ErrorBody = response.json().await.unwrap();
            assert_eq!(body.error, ErrorCode::Malformed, "{feed}?{query}");
        }
        // The largest a database keeps is still a cursor: past everything, so empty.
        let page = bob.client.changes(ns, i64::MAX as u64, None).await.unwrap();
        assert!(page.entries.is_empty() && !page.more);
    }
}

pub async fn every_revision_over_http<B: Backend>(server: B) {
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

pub async fn commit_and_pull_over_http<B: Backend>(server: B) {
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

pub async fn wait_returns_at_once_when_already_behind<B: Backend>(server: B) {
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
    // At once: well before the first check, 10 seconds on, with room for a busy server.
    assert!(started.elapsed() < Duration::from_secs(5));
}

pub async fn wait_is_woken_by_another_devices_commit<B: Backend>(server: B) {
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
        elapsed < Duration::from_secs(15),
        "woken promptly, not at the timeout"
    );
}

pub async fn wait_on_two_namespaces_is_woken_by_either<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let desktop = server.login(&bob, "desktop").await;
    // A second namespace mounted for Bob, as a shared folder would be.
    let (home, extra) = (bob.namespace_id, NamespaceId::random());
    server.add_namespace(extra, bob.user_id).await;
    server.add_mount(bob.user_id, extra, "/extra").await;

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
            elapsed < Duration::from_secs(15),
            "woken promptly, not at the timeout"
        );
    }
}

pub async fn wait_times_out_with_nothing<B: Backend>(server: B) {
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
