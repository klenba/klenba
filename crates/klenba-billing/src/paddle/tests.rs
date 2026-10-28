use serde_json::json;

use super::*;
use crate::http::Response;
use crate::testing::FakeHttp;

const PRICES: &str = r#"{
    "pri_100m": "gb100:monthly", "pri_100y": "gb100:yearly",
    "pri_500m": "gb500:monthly", "pri_500y": "gb500:yearly",
    "pri_1tm": "tb1:monthly", "pri_1ty": "tb1:yearly"
}"#;

fn client(answers: Vec<(u16, serde_json::Value)>) -> PaddleClient<FakeHttp> {
    let http = FakeHttp::default();
    for (status, body) in answers {
        http.answers.borrow_mut().push_back(Response {
            status,
            body: body.to_string(),
        });
    }
    PaddleClient::new(http, Prices::parse(PRICES).unwrap())
}

fn sub(status: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut sub = json!({
        "id": "sub_01abc",
        "status": status,
        "customer_id": "ctm_01abc",
        "items": [{ "status": "active", "quantity": 1, "price": { "id": "pri_500m" } }],
        "custom_data": { "username": "ana" },
        "scheduled_change": null,
        "canceled_at": null,
    });
    for (key, value) in extra.as_object().unwrap() {
        sub[key] = value.clone();
    }
    json!({ "data": sub, "meta": { "request_id": "x" } })
}

async fn state(body: serde_json::Value) -> Result<ProviderSub> {
    client(vec![(200, body)]).subscription("sub_01abc").await
}

#[test]
fn the_price_list_names_plans_and_periods() {
    let prices = Prices::parse(PRICES).unwrap();
    assert_eq!(
        prices.lookup("pri_500m"),
        Some((Plan::Gb500, Period::Monthly))
    );
    assert_eq!(prices.lookup("pri_1ty"), Some((Plan::Tb1, Period::Yearly)));
    assert_eq!(prices.lookup("pri_other"), None);
    for bad in [
        "",
        "[]",
        r#"{"pri_x": 5}"#,
        r#"{"pri_x": "gb500"}"#,
        r#"{"pri_x": "gb200:monthly"}"#,
        r#"{"pri_x": "gb500:weekly"}"#,
    ] {
        assert!(Prices::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn times_are_read_as_paddle_writes_them() {
    assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_time("2027-01-15T00:00:00Z"), Some(1_799_971_200));
    assert_eq!(
        parse_time("2024-02-29T23:59:59.999999Z"),
        Some(1_709_251_199)
    );
    assert_eq!(parse_time("2026-10-26T12:34:56Z"), Some(1_793_018_096));
    assert_eq!(parse_time("2026-12-31T23:59:59Z"), Some(1_798_761_599));
    assert_eq!(parse_time("2026-03-01T00:00:00Z"), Some(1_772_323_200));
    // An offset is applied: 10:00 at +10:00 is midnight UTC.
    assert_eq!(parse_time("2027-01-15T10:00:00+10:00"), Some(1_799_971_200));
    assert_eq!(parse_time("2027-01-14T19:00:00-05:00"), Some(1_799_971_200));
    for bad in [
        "",
        "soon",
        "2027-13-01T00:00:00Z",
        "2027-01-15",
        "2027-01-15T25:00:00Z",
    ] {
        assert_eq!(parse_time(bad), None, "{bad:?}");
    }
}

#[test]
fn the_time_here_agrees_with_the_date_the_mail_prints() {
    for unix in [0, 86_399, 1_709_251_199, 1_800_000_000, 4_102_444_800] {
        let date = crate::mail::utc_date(unix);
        assert_eq!(
            parse_time(&format!("{date}T00:00:00Z")),
            Some(unix - unix.rem_euclid(86_400))
        );
    }
}

#[tokio::test]
async fn an_active_subscription_is_paid_for_and_its_plan_is_the_price() {
    let got = state(sub("active", json!({}))).await.unwrap();
    assert_eq!(
        got,
        ProviderSub {
            plan: Plan::Gb500,
            period: Period::Monthly,
            status: Status::Active
        }
    );
}

#[tokio::test]
async fn the_request_is_a_get_of_the_subscription_and_nothing_else() {
    let c = client(vec![(200, sub("active", json!({})))]);
    c.subscription("sub_01abc").await.unwrap();
    assert_eq!(
        *c.http.sent.borrow(),
        [(
            "GET".to_owned(),
            "/subscriptions/sub_01abc".to_owned(),
            None
        )]
    );
}

#[tokio::test]
async fn a_charge_being_retried_is_retrying_not_cancelled() {
    let got = state(sub("past_due", json!({}))).await.unwrap();
    assert_eq!(got.status, Status::Retrying);
}

#[tokio::test]
async fn a_cancelled_subscription_ends_when_paddle_says() {
    let got = state(sub(
        "canceled",
        json!({ "canceled_at": "2027-01-15T00:00:00Z" }),
    ))
    .await
    .unwrap();
    assert_eq!(
        got.status,
        Status::Cancelled {
            effective_at: 1_799_971_200
        }
    );
}

#[tokio::test]
async fn a_cancellation_scheduled_for_the_end_of_the_term_is_cancelled_with_a_time_ahead() {
    let got = state(sub(
        "active",
        json!({ "scheduled_change": {
            "action": "cancel",
            "effective_at": "2027-06-01T00:00:00Z",
            "resume_at": null
        } }),
    ))
    .await
    .unwrap();
    assert_eq!(
        got.status,
        Status::Cancelled {
            effective_at: 1_811_808_000
        }
    );
}

#[tokio::test]
async fn a_scheduled_change_that_is_not_a_cancellation_changes_nothing() {
    let got = state(sub(
        "active",
        json!({ "scheduled_change": { "action": "resume", "effective_at": "2027-06-01T00:00:00Z" } }),
    ))
    .await
    .unwrap();
    assert_eq!(got.status, Status::Active);
}

#[tokio::test]
async fn a_paused_subscription_is_not_paying() {
    let got = state(sub(
        "paused",
        json!({ "paused_at": "2027-01-15T00:00:00Z" }),
    ))
    .await
    .unwrap();
    assert_eq!(
        got.status,
        Status::Cancelled {
            effective_at: 1_799_971_200
        }
    );
}

#[tokio::test]
async fn what_is_not_understood_is_an_error_not_a_guess() {
    for body in [
        sub("expired", json!({})),
        sub("canceled", json!({})),
        sub("canceled", json!({ "canceled_at": "yesterday" })),
        sub("active", json!({ "items": [] })),
        sub(
            "active",
            json!({ "items": [{ "status": "active", "price": { "id": "pri_other" } }] }),
        ),
        sub("active", json!({ "items": [{ "status": "active" }] })),
        sub(
            "active",
            json!({ "items": [
            { "status": "active", "price": { "id": "pri_500m" } },
            { "status": "active", "price": { "id": "pri_1tm" } }
        ] }),
        ),
        json!({ "data": null }),
        json!({}),
    ] {
        assert!(state(body.clone()).await.is_err(), "{body}");
    }
}

#[tokio::test]
async fn an_item_that_is_no_longer_billed_does_not_count() {
    // After a change of plan Paddle may still list the old item, inactive.
    let got = state(sub(
        "active",
        json!({ "items": [
            { "status": "inactive", "price": { "id": "pri_100m" } },
            { "status": "active", "price": { "id": "pri_1ty" } }
        ] }),
    ))
    .await
    .unwrap();
    assert_eq!((got.plan, got.period), (Plan::Tb1, Period::Yearly));
}

#[tokio::test]
async fn a_failed_call_is_an_error_that_says_what_was_asked_and_not_the_answer() {
    let c = client(vec![(
        403,
        json!({ "error": { "detail": "Bearer secret-key-in-the-answer" } }),
    )]);
    let e = c.subscription("sub_01abc").await.unwrap_err();
    assert_eq!(e.0, "GET /subscriptions/sub_01abc answered 403");
    assert!(!e.0.contains("secret"));
}

#[tokio::test]
async fn an_id_that_is_not_paddles_is_never_put_in_a_path() {
    for id in [
        "",
        "sub_",
        "sub_../customers",
        "sub_a/b",
        "ctm_01abc",
        "SUB_1",
        "sub_a b",
    ] {
        let c = client(vec![]);
        assert!(c.subscription(id).await.is_err(), "{id:?}");
        assert!(c.http.sent.borrow().is_empty(), "{id:?} was sent");
    }
}

#[tokio::test]
async fn the_checkout_has_the_address_the_username_and_the_return_token() {
    let c = client(vec![
        (
            200,
            sub(
                "active",
                json!({ "custom_data": { "username": "ana", "return_token": "TOKEN" } }),
            ),
        ),
        (
            200,
            json!({ "data": { "id": "ctm_01abc", "email": "ana@example.com" } }),
        ),
    ]);
    let got = c.checkout("sub_01abc").await.unwrap();
    assert_eq!(
        got,
        Checkout {
            email: "ana@example.com".into(),
            username: Some("ana".into()),
            return_token: Some("TOKEN".into()),
        }
    );
    let paths: Vec<String> = c.http.sent.borrow().iter().map(|r| r.1.clone()).collect();
    assert_eq!(paths, ["/subscriptions/sub_01abc", "/customers/ctm_01abc"]);
}

#[tokio::test]
async fn a_checkout_without_custom_data_has_no_username() {
    let c = client(vec![
        (200, sub("active", json!({ "custom_data": null }))),
        (200, json!({ "data": { "email": "ana@example.com" } })),
    ]);
    let got = c.checkout("sub_01abc").await.unwrap();
    assert_eq!((got.username, got.return_token), (None, None));
}

#[tokio::test]
async fn a_customer_that_cannot_be_read_is_an_error() {
    let c = client(vec![(200, sub("active", json!({ "customer_id": "../x" })))]);
    assert!(c.checkout("sub_01abc").await.is_err());
    assert_eq!(
        c.http.sent.borrow().len(),
        1,
        "only the subscription was asked for"
    );
    let c = client(vec![(200, sub("active", json!({}))), (404, json!({}))]);
    assert!(c.checkout("sub_01abc").await.is_err());
}

#[test]
fn a_subscription_event_names_its_subscription_by_its_own_id() {
    let body = json!({
        "event_id": "evt_1", "event_type": "subscription.canceled",
        "occurred_at": "2027-01-15T00:00:00Z", "notification_id": "ntf_1",
        "data": { "id": "sub_01abc", "status": "canceled" }
    })
    .to_string();
    assert_eq!(
        parse_event(body.as_bytes()).unwrap(),
        Event {
            id: "evt_1".into(),
            kind: "subscription.canceled".into(),
            subscription_id: Some("sub_01abc".into())
        }
    );
}

#[test]
fn a_transaction_event_names_the_subscription_it_belongs_to() {
    let body = json!({
        "event_id": "evt_2", "event_type": "transaction.completed",
        "data": { "id": "txn_1", "subscription_id": "sub_01abc" }
    })
    .to_string();
    assert_eq!(
        parse_event(body.as_bytes()).unwrap().subscription_id,
        Some("sub_01abc".into())
    );
}

#[test]
fn an_event_about_no_subscription_says_so() {
    for data in [
        json!({ "id": "txn_1", "subscription_id": null }),
        json!({ "id": "txn_1" }),
        json!({ "id": "txn_1", "subscription_id": "../x" }),
    ] {
        let body = json!({ "event_id": "e", "event_type": "transaction.created", "data": data });
        assert_eq!(
            parse_event(body.to_string().as_bytes())
                .unwrap()
                .subscription_id,
            None
        );
    }
    // A transaction's own ID is not a subscription's.
    let body = json!({ "event_id": "e", "event_type": "transaction.created",
        "data": { "id": "sub_01abc" } });
    assert_eq!(
        parse_event(body.to_string().as_bytes())
            .unwrap()
            .subscription_id,
        None
    );
}

#[test]
fn what_is_not_an_event_is_an_error() {
    for bad in [&b""[..], b"{}", b"[]", br#"{"event_id":"e"}"#, b"not json"] {
        assert!(parse_event(bad).is_err());
    }
}

#[tokio::test]
async fn a_transaction_names_the_subscription_it_started_once_there_is_one() {
    let paddle = client(vec![
        (
            200,
            json!({ "data": { "id": "txn_01abc", "subscription_id": null } }),
        ),
        (
            200,
            json!({ "data": { "id": "txn_01abc", "subscription_id": "sub_01abc" } }),
        ),
    ]);
    assert_eq!(paddle.subscription_of("txn_01abc").await.unwrap(), None);
    assert_eq!(
        paddle.subscription_of("txn_01abc").await.unwrap(),
        Some("sub_01abc".to_owned())
    );
    assert_eq!(
        paddle.http.sent.borrow()[0],
        ("GET".to_owned(), "/transactions/txn_01abc".to_owned(), None)
    );
}

#[tokio::test]
async fn a_transaction_id_that_is_not_paddles_is_never_put_in_a_path() {
    let paddle = client(vec![]);
    for id in ["", "txn_", "txn_../x", "sub_01abc", "txn_AB", "txn_a/b?c"] {
        assert!(paddle.subscription_of(id).await.is_err(), "{id:?}");
    }
    assert!(paddle.http.sent.borrow().is_empty());
}
