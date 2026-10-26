//! The public billing Worker under Miniflare: it answers a health request, and its D1
//! records and codes keep their contracts.

mod common;

use common::{client, worker};

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn it_answers_a_health_request() {
    let w = worker().await;
    let answer: serde_json::Value = client()
        .get(format!("{}/health", w.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answer["status"], "ok", "{}", w.log_tail());
    assert!(answer["version"].is_string());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_unknown_path_is_not_found() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/v1/admin/users", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_d1_records_keep_the_store_contract() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/__test/store", w.url))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}\n{}", w.log_tail());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_d1_codes_keep_the_codes_contract() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/__test/codes", w.url))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}\n{}", w.log_tail());
}

const SECRET: &str = "pdl_ntfset_test_secret";
const EVENT: &str = r#"{"event_type":"transaction.completed","data":{"id":"txn_1"}}"#;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

async fn post(signature: Option<String>, body: &str) -> reqwest::Response {
    let w = worker().await;
    let mut request = client()
        .post(format!("{}/paddle/webhook", w.url))
        .body(body.to_owned());
    if let Some(signature) = signature {
        request = request.header("Paddle-Signature", signature);
    }
    request.send().await.unwrap()
}

fn signed(secret: &str, ts: i64, body: &str) -> String {
    format!(
        "ts={ts};h1={}",
        klenba_billing::signature::sign(secret, ts, body.as_bytes())
    )
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_webhook_with_a_valid_signature_is_not_handled_yet_and_so_not_acknowledged() {
    let response = post(Some(signed(SECRET, now(), EVENT)), EVENT).await;
    // 501, not 200: Paddle retries what it is not told was received.
    assert_eq!(response.status(), 501, "{}", worker().await.log_tail());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_webhook_without_a_valid_signature_is_rejected_the_same_way() {
    let ts = now();
    let wrong_secret = signed("another", ts, EVENT);
    let other_body = signed(SECRET, ts, r#"{"event_type":"subscription.canceled"}"#);
    let stale = signed(SECRET, ts - 3_600, EVENT);
    let cases = [
        ("none", None),
        ("garbage", Some("garbage".to_owned())),
        ("a wrong secret", Some(wrong_secret)),
        ("another body's", Some(other_body)),
        ("an old one", Some(stale)),
    ];
    for (what, signature) in cases {
        let response = post(signature, EVENT).await;
        assert_eq!(response.status(), 400, "{what}");
        assert_eq!(response.text().await.unwrap(), "rejected", "{what}");
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_webhook_takes_only_post_and_the_secret_stays_out_of_the_log() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/paddle/webhook", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 405);
    post(Some(signed("another", now(), EVENT)), EVENT).await;
    // The console's lines reach the log a moment after the answer.
    let mut waited = 0;
    while !w.log().contains("a webhook was rejected: Mismatch") && waited < 50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        waited += 1;
    }
    assert!(w.log().contains("a webhook was rejected: Mismatch"));
    assert!(!w.log().contains(SECRET), "the secret reached the log");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_d1_pickups_keep_the_pickups_contract() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/__test/pickups", w.url))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}\n{}", w.log_tail());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_d1_name_requests_keep_the_names_contract() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/__test/names", w.url))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}\n{}", w.log_tail());
}
