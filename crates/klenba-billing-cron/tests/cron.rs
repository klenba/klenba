//! The deletion Worker under Miniflare: it has no way in, and a pass with no payment
//! provider set up deletes nothing.

mod common;

use std::time::Duration;

use common::{client, worker};

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn it_cannot_be_reached_by_a_request() {
    let w = worker().await;
    for path in ["/", "/health", "/v1/admin/users", "/__test/store"] {
        let response = client()
            .get(format!("{}{path}", w.url))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert!(
            status.is_server_error(),
            "{path} answered {status}: a Worker with no fetch handler answers every request with an error\n{body}"
        );
        assert!(!body.contains("test-deletion-token"), "{path}");
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_pass_without_a_payment_provider_deletes_nothing_and_says_so() {
    let w = worker().await;
    let response = client()
        .get(format!("{}/run", w.state_url))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", w.log_tail());

    // The line is logged when the pass ends, a moment after the trigger answers.
    let mut line = None;
    for _ in 0..50 {
        line = w
            .log()
            .lines()
            .find(|l| l.contains("deletion pass"))
            .map(str::to_owned);
        if line.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let line = line.unwrap_or_else(|| panic!("no pass was logged:\n{}", w.log_tail()));
    assert!(line.contains("(dry run)"), "{line}");
    assert!(line.contains("0 deleted, 0 would be deleted"), "{line}");
    assert!(
        line.contains("sub_old failed: the payment provider is not set up yet"),
        "{line}"
    );
    assert!(!line.contains("ana"), "no username in the log: {line}");
    assert!(!w.log().contains("test-deletion-token"));

    let state: serde_json::Value = client()
        .get(&w.state_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(state["deletion_log"].as_array().unwrap().len(), 0);
    assert!(state["subscriptions"][0]["deleted_at"].is_null());
    assert_eq!(state["subscriptions"][0]["username"], "ana");
}
