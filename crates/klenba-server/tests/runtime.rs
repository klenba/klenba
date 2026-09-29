//! The server's runtime over real HTTP: health, JSON errors, body limits.

mod common;

use common::{ServerExt, TestServer};
use klenba_protocol::ErrorCode;
use klenba_protocol::limits::MAX_JSON_BODY;

#[tokio::test]
async fn health_over_http() {
    let server = TestServer::start().await;
    let health = server.client().health().await.unwrap();
    assert_eq!(health.status, "ok");
}

#[tokio::test]
async fn unknown_routes_get_a_json_404() {
    let server = TestServer::start().await;
    let response = reqwest::get(format!("{}/v1/nothing-here", server.url))
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    let body: klenba_protocol::ErrorBody = response.json().await.unwrap();
    assert_eq!(body.error, ErrorCode::NotFound);
}

#[tokio::test]
async fn oversized_json_bodies_get_413() {
    let server = TestServer::start().await;
    let big = format!("{{\"username\":\"{}\"}}", "x".repeat(MAX_JSON_BODY));
    let response = reqwest::Client::new()
        .post(format!("{}/v1/prelogin", server.url))
        .header("content-type", "application/json")
        .body(big)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
    let body: klenba_protocol::ErrorBody = response.json().await.unwrap();
    assert_eq!(body.error, ErrorCode::TooLarge);
}
