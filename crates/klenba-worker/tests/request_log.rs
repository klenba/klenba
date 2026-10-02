//! The Worker logs one line per request to the front door, naming its route and never its
//! path (docs/server.md). Alone in its own test binary, and so its own Worker and log.

mod common;

use std::time::{Duration, Instant};

use common::worker;
use klenba_protocol::limits::MAX_JSON_BODY;
use serde_json::Value;

/// Waits for the request line whose route is `route`, and answers it.
async fn line(route: &str) -> Value {
    let w = worker().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = w.log().lines().find_map(|text| {
            let line: Value = serde_json::from_str(&text[text.find("{\"route\"")?..]).ok()?;
            (line["route"] == route).then_some(line)
        });
        if let Some(line) = found {
            return line;
        }
        assert!(
            Instant::now() < deadline,
            "no line for {route}:\n{}",
            w.log_tail()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn each_request_is_logged_by_its_route_and_never_its_path() {
    let w = worker().await;
    // A deployed Worker's lines go to Cloudflare, not to a log these tests can read.
    if w.is_deployed() {
        return;
    }

    let code = "made-up-invite-code-7f3a9c";
    let (status, _) = w.get(&format!("/v1/invites/{code}")).await;
    let invite = line("invite").await;
    assert_eq!(invite["method"], "GET");
    assert_eq!(invite["status"], status);
    assert!(invite["ms"].is_u64());
    assert_eq!(
        invite.as_object().unwrap().len(),
        4,
        "route, method, status and ms only: {invite}"
    );
    assert!(!w.log().contains(code), "the code is in the log");

    let oversized = common::client()
        .post(format!("{}/v1/login", w.url))
        .body(vec![b' '; MAX_JSON_BODY + 1]);
    let (status, _) = common::fetch(oversized).await.unwrap();
    assert_eq!(status, 413);
    let login = line("login").await;
    assert_eq!(
        (&login["method"], &login["status"]),
        (&"POST".into(), &413.into())
    );

    let (status, _) = w.get("/v1/no/such/route").await;
    assert_eq!(status, 404);
    assert_eq!(line("not_found").await["status"], 404);
}
