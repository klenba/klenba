//! Accounts over real HTTP (the `accounts` spec), where only the home server applies:
//! restarts and trusted proxies. The rest of the spec's tests are in the shared API suite
//! (`klenba-api-conformance`), which `api.rs` runs against the home server.

mod common;

use common::{Account, ServerExt, TestServer};
use klenba_protocol::*;

fn status(e: &klenba_client::api::ApiError) -> u16 {
    e.status().expect("an HTTP error status")
}

fn login_request(account: &Account, key: [u8; 32]) -> LoginRequest {
    LoginRequest {
        username: account.username.clone(),
        password_auth_key: key,
        device_name: "desktop".into(),
    }
}

// ---- Throttling ---------------------------------------------------------------------------

#[tokio::test]
async fn a_restart_does_not_reset_the_count() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    for _ in 0..10 {
        let err = server
            .client()
            .login(&login_request(&bob, [0; 32]))
            .await
            .unwrap_err();
        assert_eq!(status(&err), 401);
    }
    let server = server.reopen().await;
    let err = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap_err();
    assert_eq!(status(&err), 429, "still throttled after a restart");
}

async fn raw_login(server: &TestServer, username: &str, forwarded_for: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{}/v1/login", server.url))
        .header("x-forwarded-for", forwarded_for)
        .json(&serde_json::json!({
            "username": username,
            "password_auth_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "device_name": "x",
        }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn forwarded_for_from_an_untrusted_client_is_ignored() {
    let server = TestServer::start().await;
    // Ten failures for different usernames, each claiming a different address.
    for i in 0..10 {
        assert_eq!(
            raw_login(&server, &format!("user{i}"), &format!("198.51.100.{i}")).await,
            401
        );
    }
    // The server counted them all against the real address, so it is now throttled.
    assert_eq!(
        raw_login(&server, "someone-else", "203.0.113.77").await,
        429
    );
}

#[tokio::test]
async fn forwarded_for_from_a_trusted_proxy_is_believed() {
    let server = TestServer::start_with(vec!["127.0.0.1".parse().unwrap()]).await;
    for i in 0..10 {
        assert_eq!(
            raw_login(&server, &format!("user{i}"), &format!("198.51.100.{i}")).await,
            401
        );
    }
    // Each failure counted against the client address the proxy reported.
    assert_eq!(
        raw_login(&server, "someone-else", "203.0.113.77").await,
        401
    );
}

/// A proxy may add its address as a second `X-Forwarded-For` header rather than append
/// to the client's: the headers are read as one list, in order, so the address the proxy
/// reported is the one counted, not the one the client wrote.
#[tokio::test]
async fn repeated_forwarded_for_headers_are_read_as_one_list() {
    let server = TestServer::start_with(vec!["127.0.0.1".parse().unwrap()]).await;
    let login = |username: String, headers: &[&str]| {
        let mut request = reqwest::Client::new()
            .post(format!("{}/v1/login", server.url))
            .json(&serde_json::json!({
                "username": username,
                "password_auth_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                "device_name": "x",
            }));
        for value in headers {
            request = request.header("x-forwarded-for", *value);
        }
        async move { request.send().await.unwrap().status().as_u16() }
    };
    for i in 0..10 {
        let forged = format!("198.51.100.{i}");
        assert_eq!(
            login(format!("user{i}"), &[&forged, "203.0.113.5"]).await,
            401
        );
    }
    assert_eq!(
        login("someone-else".into(), &["203.0.113.5"]).await,
        429,
        "every failure counted against the address the proxy reported"
    );
}
