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
