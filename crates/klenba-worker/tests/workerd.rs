//! The Worker in workerd, under `wrangler dev --env test`: klenba-rules' namespace cases
//! run inside it, and the guarantees a Durable Object gives per call are tested between
//! requests.
//!
//! These need Node.js (for `npx wrangler`) and `worker-build`, so they are ignored unless
//! asked for: `cargo test -p klenba-worker -- --ignored`.

mod common;

use common::{commit, create, namespace, seq, update, worker};
use klenba_core::ChunkId;
use klenba_protocol::{ChunkRef, Op};
use reqwest::Method;
use serde_json::json;

// ---- The harness itself ------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn a_new_namespace_is_empty() {
    let w = worker().await;
    let ns = namespace();
    assert_eq!(seq(w, &ns).await, 0);
    let (status, page) = w.get(&format!("/ns/{ns}/changes?since=0")).await;
    assert_eq!(status, 200);
    assert_eq!(page["entries"], json!([]));
    assert_eq!(
        (page["cursor"].as_u64(), page["more"].as_bool()),
        (Some(0), Some(false))
    );
}

// ---- klenba-rules' namespace cases, inside the Worker ------------------------------------

const CASES: [&str; 13] = [
    "an_empty_namespace_reads_empty",
    "entries_revisions_and_chunks",
    "operations_and_revisions",
    "revision_conflicts",
    "tree_rules",
    "chunk_references",
    "one_conflict_does_not_sink_the_batch",
    "edit_beats_delete",
    "changes_feed",
    "revision_feed",
    "recording_chunks",
    "cleanup_of_uncommitted_chunks",
    "sweeping_leftovers",
];

#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn the_namespace_cases_pass_inside_the_worker() {
    let w = worker().await;
    let mut failed = Vec::new();
    for case in CASES {
        // A failing case panics, and its request fails or never answers.
        let answer = w
            .send(
                Method::POST,
                &format!("/__conformance/namespace/{case}"),
                None,
            )
            .await;
        if !answer.is_ok_and(|(status, _)| status == 200) {
            failed.push(case);
        }
    }
    assert!(failed.is_empty(), "failed: {failed:?}\n{}", w.log_tail());
}

const ACCOUNTS_CASES: [&str; 8] = [
    "reachable",
    "invites_and_users",
    "devices",
    "namespaces_and_mounts",
    "owners_and_their_quota",
    "a_signed_in_device_brings_its_mounts",
    "failed_sign_ins_are_kept_per_key",
    "ten_failed_sign_ins_throttle_until_the_window_passes",
];

#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn the_accounts_cases_pass_inside_the_worker() {
    let w = worker().await;
    let mut failed = Vec::new();
    for case in ACCOUNTS_CASES {
        let answer = w
            .send(
                Method::POST,
                &format!("/__conformance/accounts/{case}"),
                None,
            )
            .await;
        if !answer.is_ok_and(|(status, _)| status == 200) {
            failed.push(case);
        }
    }
    assert!(failed.is_empty(), "failed: {failed:?}\n{}", w.log_tail());
}

// ---- What a Durable Object guarantees per call, tested between requests ----------------

/// Writes are serialized: concurrent commits get distinct, gapless sequence values.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn concurrent_commits_get_every_sequence_value_once() {
    let w = worker().await;
    let ns = namespace();
    let commits: Vec<_> = (1..=20)
        .map(|n| {
            let ns = ns.clone();
            tokio::spawn(async move { commit(w, &ns, vec![create(n, n)]).await })
        })
        .collect();
    let mut seqs = Vec::new();
    for c in commits {
        let results = c.await.unwrap();
        assert_eq!(results[0].0, "ok");
        seqs.push(results[0].1);
    }
    seqs.sort();
    assert_eq!(seqs, (1..=20).collect::<Vec<u64>>());
    assert_eq!(seq(w, &ns).await, 20);
}

/// One winner: racing creates of one name, and racing edits of one file.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn racing_changes_have_one_winner() {
    let w = worker().await;
    let ns = namespace();
    let race = |ops: fn(u32) -> Op, count: u32| {
        let ns = ns.clone();
        async move {
            let tasks: Vec<_> = (1..=count)
                .map(|n| {
                    let ns = ns.clone();
                    tokio::spawn(async move { commit(w, &ns, vec![ops(n)]).await.remove(0).0 })
                })
                .collect();
            let mut codes = Vec::new();
            for t in tasks {
                codes.push(t.await.unwrap());
            }
            codes
        }
    };
    let creates = race(|n| create(n, 42), 20).await;
    assert_eq!(
        creates.iter().filter(|c| *c == "ok").count(),
        1,
        "{creates:?}"
    );
    assert!(
        creates.iter().all(|c| c == "ok" || c == "name_taken"),
        "{creates:?}"
    );

    assert_eq!(commit(w, &ns, vec![create(100, 100)]).await[0].0, "ok");
    let edits = race(|_| update(100, 1, vec![]), 10).await;
    assert_eq!(edits.iter().filter(|c| *c == "ok").count(), 1, "{edits:?}");
    assert!(edits.iter().all(|c| c == "ok" || c == "stale"), "{edits:?}");
}

/// Cleanup racing a commit never removes a chunk the commit references.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn cleanup_racing_a_commit_keeps_committed_chunks() {
    let w = worker().await;
    let ns = namespace();
    for n in 1..=10u32 {
        let chunk = ChunkId::from_bytes([n as u8; 32]);
        let (status, recorded) = w
            .post(
                &format!("/ns/{ns}/record"),
                json!({"id": chunk.to_hex(), "size": 10, "name": "a1", "now": 0}),
            )
            .await;
        assert_eq!((status, &recorded["outcome"]), (200, &json!("recorded")));
        assert_eq!(commit(w, &ns, vec![create(n, n)]).await[0].0, "ok");

        let committing = {
            let ns = ns.clone();
            tokio::spawn(async move {
                let chunks = vec![ChunkRef { id: chunk, len: 10 }];
                commit(w, &ns, vec![update(n, 1, chunks)]).await.remove(0).0
            })
        };
        let cleaning = {
            let ns = ns.clone();
            tokio::spawn(async move {
                w.post(&format!("/ns/{ns}/cleanup"), json!({"now": 1_000_000_000}))
                    .await
            })
        };
        let result = committing.await.unwrap();
        let (status, cleaned) = cleaning.await.unwrap();
        assert_eq!(status, 200, "{cleaned}\n{}", w.log_tail());
        let (_, missing) = w
            .post(
                &format!("/ns/{ns}/missing"),
                json!({"ids": [chunk.to_hex()]}),
            )
            .await;
        match result.as_str() {
            "ok" => assert_eq!(missing["missing"], json!([]), "committed chunk kept"),
            other => assert_eq!(other, "missing_chunks"),
        }
    }
}

/// A call that fails, or abandons a transaction that wrote, leaves nothing behind.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn a_failed_or_abandoned_call_rolls_back() {
    let w = worker().await;
    let ns = namespace();
    assert_eq!(commit(w, &ns, vec![create(1, 1)]).await[0].0, "ok");
    for how in ["fail", "abandon"] {
        let (status, _) = w
            .post(&format!("/ns/{ns}/__rollback/{how}"), json!({}))
            .await;
        assert_eq!(status, 500, "{how}: the call reports its failure");
        assert_eq!(seq(w, &ns).await, 1, "{how}: nothing it wrote remains");
    }
}

/// The same on the Accounts object, whose test calls write an invite.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn accounts_calls_roll_back_or_keep_their_writes() {
    let w = worker().await;
    let instance = namespace();
    let invites = || async {
        let (status, count) = w.get(&format!("/__test/{instance}/__invites")).await;
        assert_eq!(status, 200, "{count}");
        count.as_u64().unwrap()
    };
    for (how, kept) in [("fail", 0), ("abandon", 0), ("commit_then_fail", 1)] {
        let (status, _) = w
            .post(&format!("/__test/{instance}/__rollback/{how}"), json!({}))
            .await;
        assert_eq!(status, 500, "{how}: the call reports its failure");
        assert_eq!(invites().await, kept, "{how}");
    }
}

/// A call that commits and then answers an error keeps what it committed, as on SQLite.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn a_call_that_commits_then_fails_keeps_its_write() {
    let w = worker().await;
    let ns = namespace();
    assert_eq!(commit(w, &ns, vec![create(1, 1)]).await[0].0, "ok");
    let (status, _) = w
        .post(&format!("/ns/{ns}/__rollback/commit_then_fail"), json!({}))
        .await;
    assert_eq!(status, 500, "the call reports its failure");
    assert_eq!(seq(w, &ns).await, 2, "what it committed remains");
}

/// No call sees part of another: feeds read during 100-operation commits always end on a
/// whole commit.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn reads_never_see_half_a_commit() {
    let w = worker().await;
    let ns = namespace();
    let writer = {
        let ns = ns.clone();
        tokio::spawn(async move {
            for batch in 0..10u32 {
                let ops = (0..100)
                    .map(|i| create(batch * 100 + i, batch * 100 + i))
                    .collect();
                assert!(commit(w, &ns, ops).await.iter().all(|r| r.0 == "ok"));
            }
        })
    };
    while !writer.is_finished() {
        let (status, page) = w.get(&format!("/ns/{ns}/changes?since=0")).await;
        assert_eq!(status, 200);
        let seen = page["entries"].as_array().unwrap().len();
        assert_eq!(seen % 100, 0, "saw {seen} entries: part of a commit");
    }
    writer.await.unwrap();
    assert_eq!(seq(w, &ns).await, 1000);
}

/// Each namespace is its own object: one's changes never reach another.
#[tokio::test]
#[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
async fn namespaces_are_kept_apart() {
    let w = worker().await;
    let (a, b) = (namespace(), namespace());
    assert_eq!(commit(w, &a, vec![create(1, 1)]).await[0].0, "ok");
    let chunk = ChunkId::from_bytes([7; 32]);
    w.post(
        &format!("/ns/{a}/record"),
        json!({"id": chunk.to_hex(), "size": 10, "name": "a1", "now": 0}),
    )
    .await;

    assert_eq!(seq(w, &b).await, 0);
    let (_, page) = w.get(&format!("/ns/{b}/changes?since=0")).await;
    assert_eq!(page["entries"], json!([]));
    let (_, usage) = w.get(&format!("/ns/{b}/usage")).await;
    assert_eq!(usage, json!(0));
    let (_, missing) = w
        .post(
            &format!("/ns/{b}/missing"),
            json!({"ids": [chunk.to_hex()]}),
        )
        .await;
    assert_eq!(missing["missing"], json!([chunk.to_hex()]));
}
