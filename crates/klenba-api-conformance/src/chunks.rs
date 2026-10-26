//! Chunk upload, download and quotas (the `chunk-storage` spec).

use std::collections::BTreeMap;
use std::time::Duration;

use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::limits::{MAX_CHUNK_BODY, MAX_MISSING_IDS};
use klenba_protocol::*;

use crate::{Backend, pseudo_random, status};

pub async fn upload_resume_download_and_write_once<B: Backend>(server: B) {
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

pub async fn bad_uploads_are_refused_and_store_nothing<B: Backend>(server: B) {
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

pub async fn an_interrupted_upload_stores_nothing<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let (id, envelope) = bob.encrypt_file(&pseudo_random(100_000, 2)).remove(0);
    // The whole envelope's length, half its bytes, then the connection fails: a client
    // that went away mid-upload.
    let half = envelope[..envelope.len() / 2].to_vec();
    let body = futures::stream::iter([Ok(half), Err(std::io::Error::other("gone away"))]);
    let url = format!(
        "{}/v1/namespaces/{}/chunks/{id}",
        server.url(),
        bob.namespace_id
    );
    let _unfinished = server
        .http()
        .put(url)
        .bearer_auth(&bob.session.device_token)
        .header("Content-Type", "application/octet-stream")
        .header("Content-Length", envelope.len())
        .body(reqwest::Body::wrap_stream(body))
        .send()
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        bob.client
            .missing_chunks(bob.namespace_id, &[id])
            .await
            .unwrap(),
        vec![id]
    );
}

pub async fn quotas_refuse_uploads_that_would_exceed_them<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let chunks = bob.encrypt_file(&pseudo_random(12 * 1024 * 1024, 3));
    assert!(chunks.len() >= 2, "{} chunks", chunks.len());
    let (first, second) = (&chunks[0], &chunks[1]);
    let quota = first.1.len() as u64 + 10;
    server.set_quota("bob", Some(quota)).await;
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

pub async fn the_quota_is_the_namespace_owners<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let alice = server.signup("alice", "pw").await;
    // Bob's namespace mounted for Alice too, as a shared folder would be, and a second
    // namespace of Bob's own.
    let extra = NamespaceId::random();
    server
        .add_mount(alice.user_id, bob.namespace_id, "/bob")
        .await;
    server.add_namespace(extra, bob.user_id).await;
    server.add_mount(bob.user_id, extra, "/extra").await;

    let chunks = bob.encrypt_file(&pseudo_random(12 * 1024 * 1024, 4));
    assert!(chunks.len() >= 3, "{} chunks", chunks.len());
    let size = |n: usize| chunks[n].1.len() as u64;
    let quota = size(0) + size(1) + 10;
    server.set_quota("bob", Some(quota)).await;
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

pub async fn chunks_are_per_namespace_and_other_namespaces_are_forbidden<B: Backend>(server: B) {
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

pub async fn missing_chunk_checks_are_limited_and_answer_each_id_once<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let (stored, envelope) = bob.encrypt_file(b"stored").remove(0);
    bob.client.upload_chunk(ns, stored, envelope).await.unwrap();
    let id = |i: usize| ChunkId::from_bytes(pseudo_random(32, i as u64 + 1).try_into().unwrap());

    let mut ids: Vec<ChunkId> = (0..MAX_MISSING_IDS - 3).map(id).collect();
    ids.extend([stored, id(1), id(0)]);
    let missing = bob.client.missing_chunks(ns, &ids).await.unwrap();
    assert_eq!(missing.len(), MAX_MISSING_IDS - 3, "each missing ID once");
    assert_eq!(missing[..2], [id(0), id(1)], "in the order first asked for");

    ids.push(id(MAX_MISSING_IDS));
    assert_eq!(
        status(&bob.client.missing_chunks(ns, &ids).await.unwrap_err()),
        400
    );
}

/// A lapsed account of the hosted service has a quota of zero (D5): everything it stored
/// stays downloadable, and nothing more can be uploaded, however much it deletes.
pub async fn a_zero_quota_keeps_downloads_and_refuses_every_upload<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let chunks = bob.encrypt_file(&pseudo_random(12 * 1024 * 1024, 5));
    assert!(chunks.len() >= 2, "{} chunks", chunks.len());
    let (first, second) = (&chunks[0], &chunks[1]);
    bob.client
        .upload_chunk(bob.namespace_id, first.0, first.1.clone())
        .await
        .unwrap();
    server.set_quota("bob", Some(0)).await;

    let kept = bob
        .client
        .download_chunk(bob.namespace_id, first.0)
        .await
        .unwrap();
    assert_eq!(kept, first.1);
    let err = bob
        .client
        .upload_chunk(bob.namespace_id, second.0, second.1.clone())
        .await
        .unwrap_err();
    assert_eq!(status(&err), 507);
    assert_eq!(err.code(), Some(ErrorCode::OverQuota));
    let account = bob.client.account().await.unwrap();
    assert_eq!(account.quota_bytes, Some(0));
    assert_eq!(account.usage_bytes, first.1.len() as u64);
}
