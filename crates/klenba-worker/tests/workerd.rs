//! The Worker in workerd, under Miniflare: klenba-rules' namespace and
//! accounts cases run inside it, the guarantees a Durable Object gives per call are
//! tested between requests, and so is what only the Worker's front door does. The API
//! itself is tested by the shared suite, in `api.rs`.
//!
//! These need Node.js (for Miniflare) and `worker-build`, so they are ignored unless
//! asked for: `cargo test -p klenba-worker -- --ignored`.

mod common;

use common::{commit, create, namespace, seq, this_commit, update, worker};
use klenba_core::ChunkId;
use klenba_protocol::{ChunkRef, Op};
use reqwest::Method;
use serde_json::json;

// ---- The harness itself ------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn schema_versions_are_recorded_and_migrations_run_once() {
    let w = worker().await;
    let answer = w.send(Method::POST, "/__conformance/schema", None).await;
    assert!(
        answer.as_ref().is_ok_and(|(status, _)| *status == 200),
        "{answer:?}\n{}",
        w.log_tail()
    );
}

/// What the rules log reaches the console: here, the store error a move hits when its
/// entry's revision is missing.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_rules_log_lines_reach_the_console() {
    let w = worker().await;
    let (status, _) = w
        .send(
            Method::POST,
            "/__conformance/namespace/a_move_without_its_revision_is_an_error",
            None,
        )
        .await
        .unwrap();
    assert_eq!(status, 200);
    if w.is_deployed() {
        return;
    }
    // The console's output reaches the log a moment after the answer.
    let started = std::time::Instant::now();
    while !w.log().contains("has no row for its revision") {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "no log line\n{}",
            w.log_tail()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The quota is checked by the length an upload declares, before R2 reads its body: an
/// upload over quota is refused as such even when its bytes are not an envelope, which
/// is found only by reading back what was stored.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_upload_over_quota_is_refused_before_it_is_stored() {
    use klenba_api_conformance::Backend;
    let server = common::OnWorker::new().await;
    let bob = server.signup("bob", "pw").await;
    server.set_quota("bob", Some(10)).await;
    let id = ChunkId::from_bytes([7; 32]);
    let status = common::client()
        .put(format!(
            "{}/v1/namespaces/{}/chunks/{id}",
            server.url(),
            bob.namespace_id
        ))
        .bearer_auth(&bob.session.device_token)
        .header("Content-Type", "application/octet-stream")
        .body(vec![0u8; 100])
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_eq!(status, 507);
    assert_eq!(
        bob.client
            .missing_chunks(bob.namespace_id, &[id])
            .await
            .unwrap(),
        vec![id]
    );
}

/// Health is public, and names the commit the Worker was built from: this checkout's, when
/// the harness built it, and some commit when it is a deployed one.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn health_names_the_commit() {
    let w = worker().await;
    let (status, health) =
        common::fetch(reqwest::Client::new().get(format!("{}/v1/health", w.url)))
            .await
            .unwrap();
    assert_eq!(status, 200, "{health}");
    assert_eq!(health["status"], "ok");
    let version = health["version"].as_str().expect("a version");
    if w.is_deployed() {
        assert!(!version.is_empty());
    } else {
        assert_eq!(version, this_commit());
    }
}

/// The test routes answer only requests with the test token, the admin token: without it,
/// or with a wrong one, they are not there. The front door needs none.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn test_routes_need_the_test_token() {
    let w = worker().await;
    let plain = reqwest::Client::new();
    for path in [
        "/__conformance/namespace/tree_rules".to_owned(),
        "/__conformance/accounts/reachable".to_owned(),
        "/__conformance/schema".to_owned(),
        format!("/ns/{}/seq", namespace()),
        "/__test/someone/v1/health".to_owned(),
        "/__test/someone/__clock".to_owned(),
    ] {
        for token in [None, Some("not-the-token")] {
            let mut request = plain.post(format!("{}{path}", w.url));
            if let Some(token) = token {
                request = request.header(common::TEST_TOKEN, token);
            }
            let status = request.send().await.unwrap().status().as_u16();
            assert_eq!(status, 404, "{path} with {token:?}");
        }
    }
    let health = plain
        .get(format!("{}/v1/health", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 200);
}

// ---- klenba-rules' namespace cases, inside the Worker ------------------------------------

const CASES: [&str; 18] = [
    "an_empty_namespace_reads_empty",
    "entries_revisions_and_chunks",
    "batched_reads",
    "operations_and_revisions",
    "revision_conflicts",
    "tree_rules",
    "the_root_cannot_be_created",
    "commit_limits",
    "a_move_without_its_revision_is_an_error",
    "chunk_references",
    "one_conflict_does_not_sink_the_batch",
    "edit_beats_delete",
    "changes_feed",
    "revision_feed",
    "recording_chunks",
    "cleanup_of_uncommitted_chunks",
    "sweeping_leftovers",
    "purging_empties_a_namespace",
];

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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

const ACCOUNTS_CASES: [&str; 16] = [
    "reachable",
    "invites_and_users",
    "an_invite_gives_its_user_the_quota",
    "devices",
    "namespaces_and_mounts",
    "owners_and_their_quota",
    "a_signed_in_device_brings_its_mounts",
    "failed_sign_ins_are_kept_per_key",
    "ten_failed_sign_ins_throttle_until_the_window_passes",
    "a_username_no_account_could_have_is_never_stored",
    "prelogin_looks_the_same_for_real_and_unknown_users",
    "signup_checks_the_bundle_against_the_invite",
    "password_and_recovery_key_changes",
    "recovery_bundle_and_recover",
    "revoked_devices_and_disabled_users",
    "deleting_a_user_removes_what_is_theirs",
];

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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
#[ignore = "needs Node.js and worker-build: run with --ignored"]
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

// ---- The front door -----------------------------------------------------------------------

/// Requests turned away before their body matters (no token, no such route, too large)
/// get their answers, and the requests beside them get theirs.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn requests_turned_away_early_leave_the_others_answered() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let commit = format!("{base}/v1/namespaces/{}/commit", namespace());
    let body = vec![b'x'; 64 * 1024];
    let too_large = vec![b'x'; klenba_protocol::limits::MAX_JSON_BODY + 1];
    let mut refused = Vec::new();
    for n in 0..20 {
        let (url, body, expected) = match n % 4 {
            0 => (commit.clone(), body.clone(), 401),
            1 => (format!("{base}/v1/no/such/route"), body.clone(), 404),
            2 => (format!("{base}/v1/admin/invites"), body.clone(), 401),
            _ if n < 8 => (format!("{base}/v1/login"), too_large.clone(), 413),
            _ => (commit.clone(), body.clone(), 401),
        };
        refused.push(tokio::spawn(async move {
            let response = common::fetch(
                common::client()
                    .post(&url)
                    .header("Content-Type", "application/json")
                    .body(body.clone()),
            )
            .await;
            (response.map(|(status, _)| status), expected)
        }));
    }
    let mut good = Vec::new();
    for n in 0..20 {
        let base = base.clone();
        good.push(tokio::spawn(async move {
            let response = if n % 2 == 0 {
                common::fetch(common::client().get(format!("{base}/v1/health"))).await
            } else {
                let username = json!({ "username": format!("someone{n}") });
                let url = format!("{base}/v1/prelogin");
                common::fetch(common::client().post(&url).json(&username)).await
            };
            response.map(|(status, _)| status)
        }));
    }
    for answer in good {
        assert_eq!(answer.await.unwrap().ok(), Some(200), "\n{}", w.log_tail());
    }
    for answer in refused {
        let (status, expected) = answer.await.unwrap();
        assert_eq!(status.ok(), Some(expected), "\n{}", w.log_tail());
    }
}

/// A body over the limit is refused without the Worker holding it: by its declared length,
/// or, with none declared, once it passes the limit. The requests beside it are answered.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn bodies_over_the_limit_are_refused_unheld() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let limit = klenba_protocol::limits::MAX_JSON_BODY;

    // Declared at 64 MiB, beside a stream of health checks.
    let login = format!("{base}/v1/login");
    let huge = common::client()
        .post(&login)
        .header("Content-Type", "application/json")
        .body(vec![b'x'; 64 << 20]);
    let refused = tokio::spawn(common::fetch(huge));
    let mut beside = Vec::new();
    for _ in 0..10 {
        let health = common::client().get(format!("{base}/v1/health"));
        beside.push(tokio::spawn(common::fetch(health)));
    }
    let (status, answer) = refused.await.unwrap().unwrap();
    assert_eq!(status, 413, "{answer}\n{}", w.log_tail());
    assert_eq!(answer["error"], "too_large");
    for health in beside {
        assert_eq!(health.await.unwrap().unwrap().0, 200);
    }

    // No declared length: a chunked body, a megabyte at a time, past the limit.
    let chunks = (0..=limit / (1 << 20)).map(|_| Ok::<_, std::io::Error>(vec![b'x'; 1 << 20]));
    let chunked = common::client()
        .post(&login)
        .header("Content-Type", "application/json")
        .body(reqwest::Body::wrap_stream(futures::stream::iter(chunks)));
    let (status, answer) = common::fetch(chunked).await.unwrap();
    assert_eq!(status, 413, "{answer}\n{}", w.log_tail());

    // A small body without a declared length is read as any other.
    let username = serde_json::to_vec(&json!({ "username": "someone" })).unwrap();
    let small = futures::stream::iter([Ok::<_, std::io::Error>(username)]);
    let prelogin = common::client()
        .post(format!("{base}/v1/prelogin"))
        .header("Content-Type", "application/json")
        .body(reqwest::Body::wrap_stream(small));
    let (status, answer) = common::fetch(prelogin).await.unwrap();
    assert_eq!(status, 200, "{answer}");
}

/// The admin routes take the admin token and nothing else.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_admin_routes_refuse_a_missing_or_wrong_token() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    for token in [None, Some("not the token"), Some("")] {
        let mut request = common::client()
            .post(format!("{base}/v1/admin/invites"))
            .json(&json!({ "username": "bob" }));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let status = request.send().await.unwrap().status().as_u16();
        assert_eq!(status, 401, "{token:?}");
        let mut request = common::client().get(format!("{base}/v1/admin/users"));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        assert_eq!(request.send().await.unwrap().status().as_u16(), 401);
    }
    let users = common::client()
        .get(format!("{base}/v1/admin/users"))
        .bearer_auth(common::admin_token())
        .send()
        .await
        .unwrap();
    assert_eq!(users.status().as_u16(), 200);
}

/// Accounts writes are serialized, as namespace writes are: of 20 invites for one
/// username at once, exactly one is made.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn racing_invites_for_one_username_make_one() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let invites: Vec<_> = (0..20)
        .map(|_| {
            let url = format!("{base}/v1/admin/invites");
            tokio::spawn(async move {
                common::client()
                    .post(url)
                    .bearer_auth(common::admin_token())
                    .json(&json!({ "username": "dora" }))
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16()
            })
        })
        .collect();
    let mut statuses = Vec::new();
    for invite in invites {
        statuses.push(invite.await.unwrap());
    }
    assert_eq!(
        statuses.iter().filter(|s| **s == 200).count(),
        1,
        "{statuses:?}"
    );
    assert!(
        statuses.iter().all(|s| *s == 200 || *s == 400),
        "{statuses:?}"
    );
}

// ---- Cleanup by alarm ------------------------------------------------------------------

fn unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// Stores bytes for chunk `n` in R2 with no record, and returns their name.
async fn leftover(w: &common::Worker, ns: &str, n: u8) -> String {
    let id = ChunkId::from_bytes([n; 32]).to_hex();
    let (status, name) = w
        .post(&format!("/ns/{ns}/__leftover"), json!({ "id": id }))
        .await;
    assert_eq!(status, 200, "{name}");
    name.as_str().unwrap().to_owned()
}

/// Records chunk `n` under `name`, as an upload does once its bytes are stored.
async fn record(w: &common::Worker, ns: &str, n: u8, name: &str) {
    let id = ChunkId::from_bytes([n; 32]).to_hex();
    let now = unix_millis() / 1000;
    let body = json!({ "id": id, "size": 10, "name": name, "now": now });
    let (status, recorded) = w.post(&format!("/ns/{ns}/record"), body).await;
    assert_eq!((status, &recorded["outcome"]), (200, &json!("recorded")));
}

async fn alarm_time(w: &common::Worker, ns: &str) -> Option<i64> {
    let (status, at) = w.get(&format!("/ns/{ns}/__alarm_time")).await;
    assert_eq!(status, 200, "{at}");
    at.as_i64()
}

/// An upload arms the namespace's cleanup alarm, a day and an hour ahead.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_upload_arms_the_cleanup_alarm() {
    let w = worker().await;
    let ns = namespace();
    assert_eq!(alarm_time(w, &ns).await, None, "nothing uploaded yet");
    let before = unix_millis();
    record(w, &ns, 1, "a1").await;
    let at = alarm_time(w, &ns).await.expect("armed by the upload");
    let ahead = 25 * 60 * 60 * 1000;
    assert!(
        at >= before + ahead - 60_000 && at <= unix_millis() + ahead + 60_000,
        "{at} is not a day and an hour after {before}"
    );
}

/// Run two days later, the alarm removes a chunk never committed (its record and bytes)
/// and bytes nothing records, keeps a committed chunk, and sets itself again, since there
/// were uploads after it was armed.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_alarm_removes_uncommitted_chunks_and_leftovers() {
    let w = worker().await;
    let ns = namespace();
    let (uncommitted, committed, unrecorded) = (1u8, 2u8, 3u8);
    let name = leftover(w, &ns, uncommitted).await;
    record(w, &ns, uncommitted, &name).await;
    let kept = leftover(w, &ns, committed).await;
    record(w, &ns, committed, &kept).await;
    assert_eq!(commit(w, &ns, vec![create(1, 1)]).await[0].0, "ok");
    let chunks = vec![ChunkRef {
        id: ChunkId::from_bytes([committed; 32]),
        len: 10,
    }];
    assert_eq!(commit(w, &ns, vec![update(1, 1, chunks)]).await[0].0, "ok");
    leftover(w, &ns, unrecorded).await;

    let two_days_on = unix_millis() / 1000 + 2 * 24 * 60 * 60;
    let (status, removed) = w
        .post(&format!("/ns/{ns}/__alarm"), json!({ "now": two_days_on }))
        .await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed, json!({ "chunks": 1, "leftovers": 1 }));

    let ids = [uncommitted, committed].map(|n| ChunkId::from_bytes([n; 32]).to_hex());
    let (_, missing) = w
        .post(&format!("/ns/{ns}/missing"), json!({ "ids": ids }))
        .await;
    assert_eq!(
        missing["missing"],
        json!([ids[0]]),
        "only the uncommitted one is gone"
    );
    let (_, stored) = w.get(&format!("/ns/{ns}/__stored")).await;
    let committed_file = format!("{}.{kept}", ChunkId::from_bytes([committed; 32]).to_hex());
    assert_eq!(
        stored,
        json!([committed_file]),
        "only the committed chunk's bytes are left"
    );
    assert!(
        alarm_time(w, &ns).await.is_some(),
        "set again after recent uploads"
    );
}

/// With no upload since it was armed, the alarm does not set itself again.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_alarm_stops_once_a_namespace_is_quiet() {
    let w = worker().await;
    let ns = namespace();
    record(w, &ns, 1, "a1").await;
    let now = unix_millis() / 1000;
    let (status, removed) = w
        .post(&format!("/ns/{ns}/__alarm"), json!({ "now": now }))
        .await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(alarm_time(w, &ns).await, None);
}
