//! A klenba-rules case that fails inside the Worker is reported as failing. Alone in its
//! own test binary, and so its own Worker: a panic in a Worker leaves its WebAssembly
//! instance unusable until workerd replaces it, which would fail the other tests.

mod common;

use std::time::{Duration, Instant};

use common::worker;

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_failing_case_is_reported() {
    let w = worker().await;
    let answer = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
        .post(format!("{}/__conformance/namespace/always_fails", w.url))
        .header(common::TEST_TOKEN, common::admin_token())
        .send()
        .await;
    // Its request fails, or never answers.
    assert!(
        !answer.is_ok_and(|r| r.status() == 200),
        "a failing case must not pass"
    );
    // Its message reaches Miniflare's output. A deployed Worker's goes to its logs.
    if w.is_deployed() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !w.log().contains("this case always fails") {
        assert!(Instant::now() < deadline, "no message:\n{}", w.log_tail());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
