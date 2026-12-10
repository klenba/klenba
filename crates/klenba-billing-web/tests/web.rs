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

fn event(kind: &str, subscription_id: Option<&str>) -> String {
    let data = match subscription_id {
        Some(id) if kind.starts_with("subscription.") => serde_json::json!({ "id": id }),
        Some(id) => serde_json::json!({ "id": "txn_1", "subscription_id": id }),
        None => serde_json::json!({ "id": "ctm_1" }),
    };
    serde_json::json!({
        "event_id": format!("evt_{kind}_{}", subscription_id.unwrap_or("none")),
        "event_type": kind,
        "occurred_at": "2027-01-15T00:00:00Z",
        "data": data,
    })
    .to_string()
}

async fn deliver(body: &str) -> u16 {
    post(Some(signed(SECRET, now(), body)), body)
        .await
        .status()
        .as_u16()
}

/// What the stand-in servers were asked.
async fn world() -> serde_json::Value {
    let w = worker().await;
    client()
        .get(format!("{}/__world", w.world_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn invites_for(world: &serde_json::Value, username: &str) -> usize {
    world["invites"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["username"] == username)
        .count()
}

/// What the stand-in for Email Service was handed for `address`, whose subject starts with
/// `subject`. The Worker sends before it answers, so there is nothing to wait for.
async fn mail_to(address: &str, subject: &str) -> Vec<serde_json::Value> {
    world().await["mail"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["to"] == address && m["subject"].as_str().unwrap().starts_with(subject))
        .cloned()
        .collect()
}

/// The Worker's console reaches the log a moment after the answer.
async fn log_with(text: &str) -> String {
    let w = worker().await;
    for _ in 0..50 {
        let log = w.log();
        if log.contains(text) {
            return log;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the log never said {text:?}:\n{}", w.log_tail());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_event_about_no_subscription_is_acknowledged_and_does_nothing() {
    assert_eq!(deliver(&event("customer.created", None)).await, 200);
    // The Worker returns straight after saying so. Not a count of every invite: the other
    // tests make theirs on the same stand-in at the same time.
    log_with("event evt_customer.created_none (customer.created) is about no subscription").await;
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_first_payment_makes_one_invite_with_the_quota_however_often_it_is_reported() {
    let body = event("transaction.completed", Some("sub_buyer1"));
    for _ in 0..3 {
        assert_eq!(deliver(&body).await, 200);
    }
    assert_eq!(
        deliver(&event("subscription.created", Some("sub_buyer1"))).await,
        200
    );

    let seen = world().await;
    assert_eq!(invites_for(&seen, "buyer1"), 1);
    let invite = seen["invites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["username"] == "buyer1")
        .unwrap();
    assert_eq!(invite["quota_bytes"], 500_000_000_000u64);

    // The invite was handed to Email Service once, and written as a plain message from the
    // sending address, with replies to the support mailbox.
    let mail = mail_to("buyer1@example.com", "Your klenba invite code").await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0]["from"]["email"], "noreply@klenba.app");
    assert_eq!(mail[0]["from"]["name"], "klenba");
    assert_eq!(mail[0]["replyTo"], "support@klenba.app");
    assert!(
        mail[0]["text"]
            .as_str()
            .unwrap()
            .contains("klenba signup https://api.klenba.app")
    );
    assert!(mail[0].get("html").is_none());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_mail_that_cannot_be_sent_fails_the_event_so_paddle_tries_again_and_the_log_names_no_address()
 {
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_bounce1"))).await,
        500
    );
    // The stand-in is reached by a call between Workers, which keeps an error's message and
    // drops its `code`, so only the real binding shows Cloudflare's code (task 5.3's delivery
    // test); what is proven here is that the failure is reported and holds no address.
    let log = log_with("sending mail failed: ").await;
    assert!(
        !log.contains("bounce1@example.com"),
        "an address reached the log"
    );
    assert!(mail_to("bounce1@example.com", "").await.is_empty());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_name_taken_after_payment_keeps_the_payment_and_lets_the_customer_choose_another() {
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_taken1"))).await,
        200
    );
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_taken1"))).await,
        200
    );
    assert_eq!(invites_for(&world().await, "taken1"), 0);

    let links = mail_to("taken1@example.com", "Choose another klenba username").await;
    assert_eq!(links.len(), 1, "one link however often the event came");
    let token: String = links[0]["text"]
        .as_str()
        .unwrap()
        .split("choose-name#")
        .nth(1)
        .unwrap()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    assert_eq!(token.len(), 26);

    // The page that holds the transaction's ID is handed the token, as often as it asks.
    for _ in 0..2 {
        let (code, body) = landing_of("txn_taken1").await;
        assert_eq!(code, 200);
        assert_eq!(body["status"], "name_taken");
        assert_eq!(body["token"], token.as_str());
    }

    let choose = |token: &str, username: &str| {
        let w = worker();
        let body = serde_json::json!({ "token": token, "username": username });
        async move {
            client()
                .post(format!("{}/v1/choose-name", w.await.url))
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };
    // Not the payer's token, and not a name the server could have.
    assert_eq!(choose("WRONGTOKEN", "fresh1").await.status(), 404);
    assert_eq!(choose(&token, "Not A Name").await.status(), 400);
    // A name that is taken too.
    assert_eq!(choose(&token, "taken9").await.status(), 409);

    let chosen = choose(&token, "fresh1").await;
    assert_eq!(chosen.status(), 200);
    assert_eq!(
        chosen.headers()["access-control-allow-origin"],
        "https://klenba.app"
    );
    let chosen = chosen.json::<serde_json::Value>().await.unwrap();
    assert_eq!(chosen["status"], "provisioned");
    assert!(
        chosen["code"].as_str().is_some_and(|c| c.len() == 32),
        "the code is on the page this once: {chosen}"
    );
    // Chosen again, it is the same account, and the code is not shown twice; another name
    // is refused.
    let again = choose(&token, "fresh1").await;
    assert_eq!(again.status(), 200);
    assert!(again.json::<serde_json::Value>().await.unwrap()["code"].is_null());
    assert_eq!(choose(&token, "fresh2").await.status(), 409);

    let seen = world().await;
    assert_eq!(invites_for(&seen, "fresh1"), 1);
    assert_eq!(invites_for(&seen, "fresh2"), 0);
    assert_eq!(
        mail_to("taken1@example.com", "Your klenba invite code")
            .await
            .len(),
        1
    );
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn choosing_a_name_answers_a_preflight_for_the_site_only() {
    let w = worker().await;
    let response = client()
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/v1/choose-name", w.url),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "https://klenba.app"
    );
    let get = client()
        .get(format!("{}/v1/choose-name", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), 405);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_event_that_cannot_be_acted_on_is_a_failure_for_paddle_to_retry() {
    // The stand-in Paddle does not know this subscription.
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_missing"))).await,
        500
    );
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_subscription_that_is_not_paid_makes_nothing() {
    assert_eq!(
        deliver(&event("subscription.canceled", Some("sub_gone"))).await,
        200
    );
    let seen = world().await;
    assert_eq!(invites_for(&seen, "gone"), 0);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn no_credential_reaches_the_log() {
    deliver(&event("transaction.completed", Some("sub_secret"))).await;
    log_with("event evt_transaction.completed_sub_secret").await;
    let log = worker().await.log();
    for secret in ["paddle-test-key", "test-provisioning-token", SECRET] {
        assert!(!log.contains(secret), "{secret} reached the log");
    }
}

async fn ask(path: &str, body: serde_json::Value) -> reqwest::Response {
    client()
        .post(format!("{}{path}", worker().await.url))
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn answer(path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
    let response = ask(path, body).await;
    let code = response.status().as_u16();
    (code, response.json().await.unwrap())
}

async fn username_is(name: &str) -> String {
    let (code, body) = answer("/v1/username", serde_json::json!({ "username": name })).await;
    assert_eq!(code, 200, "{name}: {body}");
    body["status"].as_str().unwrap().to_owned()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_username_is_checked_against_the_records_and_the_server() {
    assert_eq!(username_is("fresh9").await, "free");
    assert_eq!(username_is("Not A Name").await, "invalid");
    assert_eq!(username_is("inuse").await, "taken", "a user the server has");
    assert_eq!(
        username_is("held9").await,
        "taken",
        "an invite nobody has used: the users list does not show it"
    );

    // A customer who has paid holds the name, though the server has no such user yet.
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_payer1"))).await,
        200
    );
    assert_eq!(username_is("payer1").await, "taken");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_username_check_answers_the_site_only() {
    let w = worker().await;
    let response = ask("/v1/username", serde_json::json!({ "username": "fresh8" })).await;
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "https://klenba.app"
    );
    assert_eq!(response.headers()["cache-control"], "no-store");

    let preflight = client()
        .request(reqwest::Method::OPTIONS, format!("{}/v1/username", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), 204);
    let get = client()
        .get(format!("{}/v1/username", w.url))
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), 405);
    let (code, _) = answer("/v1/username", serde_json::json!({ "nope": 1 })).await;
    assert_eq!(code, 400);
}

async fn landing_of(transaction: &str) -> (u16, serde_json::Value) {
    answer(
        "/v1/checkout/status",
        serde_json::json!({ "transaction_id": transaction }),
    )
    .await
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_page_after_paying_waits_for_the_events_then_shows_the_code_once() {
    // Paddle has made no subscription yet, and has no such transaction.
    let (code, body) = landing_of("txn_pending1").await;
    assert_eq!((code, body["status"].as_str()), (200, Some("pending")));
    assert_eq!(landing_of("txn_missing").await.0, 500);

    // The subscription exists and the events have not been handled.
    let (_, body) = landing_of("txn_landed1").await;
    assert_eq!(body["status"], "pending");

    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_landed1"))).await,
        200
    );
    let (code, body) = landing_of("txn_landed1").await;
    assert_eq!(code, 200);
    assert_eq!(body["status"], "code");
    assert_eq!(body["code"].as_str().unwrap().len(), 32);
    assert_eq!(body["expires_at"], 1_900_000_000u64);

    for _ in 0..2 {
        let (_, again) = landing_of("txn_landed1").await;
        assert_eq!(again["status"], "already_shown");
        assert!(again.get("code").is_none());
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_page_after_paying_says_when_the_name_was_taken() {
    assert_eq!(
        deliver(&event("transaction.completed", Some("sub_taken3"))).await,
        200
    );
    let (code, body) = landing_of("txn_taken3").await;
    assert_eq!((code, body["status"].as_str()), (200, Some("name_taken")));
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_status_takes_only_a_transaction_id_and_keeps_it_out_of_the_log() {
    for bad in ["", "sub_landed1", "txn_../x", "txn_A", "txn_a b"] {
        assert_eq!(landing_of(bad).await.0, 400, "{bad:?}");
    }
    let w = worker().await;
    let response = ask(
        "/v1/checkout/status",
        serde_json::json!({ "transaction_id": "txn_logcheck1" }),
    )
    .await;
    assert_eq!(response.headers()["cache-control"], "no-store");
    // The Worker's console reaches the log a moment after the answer.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!w.log().contains("txn_logcheck1"));
}

/// The first delivery of a purchase made the invite and the mail, and Paddle gives an
/// endpoint five seconds: it does not then read Paddle and the API again to put right a
/// record it has just made. A later delivery, which finds the record, does.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_delivery_that_makes_the_record_does_not_read_the_servers_again() {
    let reads = || async {
        world().await["subscription_reads"]["speedy1"]
            .as_u64()
            .unwrap_or(0)
    };
    let body = event("subscription.created", Some("sub_speedy1"));
    assert_eq!(deliver(&body).await, 200);
    let first = reads().await;
    assert_eq!(deliver(&body).await, 200);
    let second = reads().await - first;
    // The handler reads the subscription, and so does the checkout's details: two. Putting
    // the record right would be a third.
    assert_eq!(first, 2, "the delivery that made the record");
    // A delivery that finds the record reads it, and then reconciles: also two.
    assert_eq!(second, 2, "a delivery that finds the record");
}

async fn seed(id: &str, username: &str, email: &str, lapsed_at: Option<i64>) {
    let w = worker().await;
    let sent = client()
        .post(format!("{}/__seed", w.world_url))
        .json(&serde_json::json!({
            "subscription_id": id,
            "username": username,
            "email": email,
            "lapsed_at": lapsed_at,
            "lapse_warned_at": lapsed_at,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 200);
}

/// The daily cron trigger, run now.
async fn run_daily() {
    let w = worker().await;
    let ran = client()
        .get(format!("{}/__run", w.world_url))
        .send()
        .await
        .unwrap();
    assert_eq!(ran.status(), 200);
}

async fn record(id: &str) -> serde_json::Value {
    let w = worker().await;
    client()
        .get(format!("{}/__record/{id}", w.world_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

const DAY: i64 = 86_400;

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_daily_pass_makes_a_cancelled_account_read_only_and_tells_the_customer_once() {
    // `sub_gone…` is cancelled at Paddle; `inuse` has an account on the server.
    seed("sub_gone1", "inuse", "lapsed1@example.com", None).await;
    run_daily().await;
    run_daily().await;

    let kept = record("sub_gone1").await;
    assert!(kept["lapsed_at"].is_i64(), "the lapse began: {kept}");
    assert!(
        kept["lapse_warned_at"].is_i64(),
        "and the notice is noted: {kept}"
    );
    let asked = world().await["quota_calls"].clone();
    assert!(
        asked
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["username"] == "inuse" && c["quota"] == 0),
        "the quota was set to zero: {asked}"
    );
    let mail = mail_to("lapsed1@example.com", "Your klenba subscription has ended").await;
    assert_eq!(mail.len(), 1, "one notice, however many passes");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_daily_pass_sends_the_last_reminder_once_when_it_falls_due() {
    // The lapse began 54 days ago, so the reminder is due: 7 days before the 60th.
    seed(
        "sub_gone2",
        "reminded2",
        "reminded2@example.com",
        Some(now() - 54 * DAY),
    )
    .await;
    run_daily().await;
    run_daily().await;

    assert!(record("sub_gone2").await["final_warned_at"].is_i64());
    let last = mail_to("reminded2@example.com", "Last reminder").await;
    assert_eq!(last.len(), 1, "one reminder, however many passes");
    let first = mail_to(
        "reminded2@example.com",
        "Your klenba subscription has ended",
    )
    .await;
    assert!(first.is_empty(), "the first notice went out on day 0");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_payment_on_day_twenty_ends_the_lapse() {
    // `sub_paid20` is active at Paddle again, though the record says it lapsed 20 days ago.
    seed(
        "sub_paid20",
        "paid20",
        "paid20@example.com",
        Some(now() - 20 * DAY),
    )
    .await;
    run_daily().await;

    let kept = record("sub_paid20").await;
    assert!(kept["lapsed_at"].is_null(), "{kept}");
    assert!(kept["lapse_warned_at"].is_null(), "{kept}");
}

// ---- A returning customer (D14) ----------------------------------------------------------

async fn asked_for_a_code(username: &str) -> (u16, serde_json::Value) {
    answer(
        "/v1/return/ask",
        serde_json::json!({ "username": username }),
    )
    .await
}

/// The code in the mail a returning customer was sent: the one line of 8 symbols.
async fn code_sent_to(address: &str) -> String {
    let mail = mail_to(address, "Your klenba code to return to your account").await;
    assert_eq!(mail.len(), 1, "one mail with a code");
    mail[0]["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.len() == 8 && l.chars().all(|c| c.is_ascii_alphanumeric()))
        .expect("a line that is the code")
        .to_owned()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn asking_for_a_code_is_answered_alike_for_every_name_and_mails_only_a_lapsed_one() {
    seed(
        "sub_goneask1",
        "haveask1",
        "haveask1@example.com",
        Some(now() - 5 * DAY),
    )
    .await;
    seed("sub_activeask2", "haveask2", "haveask2@example.com", None).await;

    let lapsed = asked_for_a_code("haveask1").await;
    assert_eq!(lapsed.0, 200);
    for name in ["haveask2", "nobodyask3", "Not A Name", ""] {
        assert_eq!(
            asked_for_a_code(name).await,
            lapsed,
            "{name:?} is answered as a lapsed account is"
        );
    }
    let sent = |address: &str| {
        let address = address.to_owned();
        async move {
            mail_to(&address, "Your klenba code to return to your account")
                .await
                .len()
        }
    };
    assert_eq!(sent("haveask1@example.com").await, 1);
    assert_eq!(sent("haveask2@example.com").await, 0, "an active account");
    let (code, _) = answer("/v1/return/ask", serde_json::json!({ "nope": 1 })).await;
    assert_eq!(code, 400);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn only_the_right_code_gives_a_token() {
    seed(
        "sub_gonecode4",
        "havecode4",
        "havecode4@example.com",
        Some(now() - 5 * DAY),
    )
    .await;
    asked_for_a_code("havecode4").await;
    let code = code_sent_to("havecode4@example.com").await;
    let check = |entered: String| async move {
        answer(
            "/v1/return/check",
            serde_json::json!({ "username": "havecode4", "code": entered }),
        )
        .await
    };
    let (refused, body) = check("AAAAAAAA".to_owned()).await;
    assert_eq!((refused, body["status"].as_str()), (403, Some("refused")));
    // Entered in lower case and with a hyphen, as the page lets a customer type it.
    let typed = format!("{}-{}", &code[..4], &code[4..]).to_lowercase();
    let (verified, body) = check(typed).await;
    assert_eq!((verified, body["status"].as_str()), (200, Some("verified")));
    assert_eq!(body["token"].as_str().unwrap().len(), 26);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_returning_customer_who_pays_gets_their_account_back_without_an_invite() {
    seed(
        "sub_goneret1",
        "haveret1",
        "haveret1@example.com",
        Some(now() - 20 * DAY),
    )
    .await;
    asked_for_a_code("haveret1").await;
    let code = code_sent_to("haveret1@example.com").await;
    let (_, body) = answer(
        "/v1/return/check",
        serde_json::json!({ "username": "haveret1", "code": code }),
    )
    .await;
    let token = body["token"].as_str().unwrap().to_owned();

    // The checkout carried the username and the token, and the new subscription is paid.
    let w = worker().await;
    let told = client()
        .post(format!("{}/__token", w.world_url))
        .json(&serde_json::json!({ "name": "retpay1", "username": "haveret1", "token": token }))
        .send()
        .await
        .unwrap();
    assert_eq!(told.status(), 200);
    assert_eq!(
        deliver(&event("subscription.created", Some("sub_retpay1"))).await,
        200
    );

    let kept = record("sub_retpay1").await;
    assert_eq!(kept["username"], "haveret1");
    assert_eq!(kept["email"], "retpay1@example.com", "the new address");
    assert!(kept["lapsed_at"].is_null(), "the lapse is cleared: {kept}");
    assert!(kept["attached_at"].is_i64(), "{kept}");
    assert!(record("sub_goneret1").await.is_null(), "one record");

    let seen = world().await;
    assert!(
        seen["quota_calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["username"] == "haveret1" && c["quota"] == 500_000_000_000u64),
        "the new plan's quota: {}",
        seen["quota_calls"]
    );
    assert_eq!(invites_for(&seen, "haveret1"), 0, "no invite");
    let invite = mail_to("retpay1@example.com", "Your klenba invite code").await;
    assert!(invite.is_empty(), "no invite mail");

    // The page after paying has no code to wait for: it says the account is back, every time.
    for _ in 0..2 {
        let (code, body) = landing_of("txn_retpay1").await;
        assert_eq!((code, body["status"].as_str()), (200, Some("returned")));
    }

    // The token was used up: the same payment handled again changes nothing.
    assert_eq!(
        deliver(&event("subscription.created", Some("sub_retpay1"))).await,
        200
    );
    assert_eq!(invites_for(&world().await, "haveret1"), 0);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_return_routes_answer_the_site_only_and_keep_nothing_in_a_cache() {
    let w = worker().await;
    for path in ["/v1/return/ask", "/v1/return/check"] {
        let response = ask(
            path,
            serde_json::json!({ "username": "nobody", "code": "AAAAAAAA" }),
        )
        .await;
        assert_eq!(
            response.headers()["access-control-allow-origin"],
            "https://klenba.app",
            "{path}"
        );
        assert_eq!(response.headers()["cache-control"], "no-store", "{path}");
        let preflight = client()
            .request(reqwest::Method::OPTIONS, format!("{}{path}", w.url))
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 204, "{path}");
        let get = client()
            .get(format!("{}{path}", w.url))
            .send()
            .await
            .unwrap();
        assert_eq!(get.status(), 405, "{path}");
    }
}
