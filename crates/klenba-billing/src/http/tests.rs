use std::cell::RefCell;

use super::*;
use crate::testing::FakeHttp;

fn client(answers: Vec<Response>) -> AdminClient<FakeHttp> {
    AdminClient::new(FakeHttp {
        answers: RefCell::new(answers.into()),
        ..FakeHttp::default()
    })
}

fn ok(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.to_owned(),
    }
}

#[tokio::test]
async fn an_invite_asks_for_the_quota_and_returns_the_code() {
    let api = client(vec![ok(
        200,
        r#"{"code":"0123456789abcdef0123456789abcdef","expires_at":1700604800}"#,
    )]);
    let Invited::Created(invite) = api.invite("ana", Some(100_000_000_000)).await.unwrap() else {
        panic!("not created");
    };
    assert_eq!(invite.expires_at, 1_700_604_800);
    assert_eq!(
        *api.http.sent.borrow(),
        [(
            "POST".to_owned(),
            "/v1/admin/invites".to_owned(),
            Some(r#"{"username":"ana","quota_bytes":100000000000}"#.to_owned())
        )]
    );
}

#[tokio::test]
async fn the_users_come_back_with_their_usage_and_quota() {
    let api = client(vec![ok(
        200,
        r#"{"users":[{"username":"ana","disabled":false,"usage_bytes":5,"quota_bytes":0,"devices":2}]}"#,
    )]);
    let users = api.users().await.unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!((users[0].usage_bytes, users[0].quota_bytes), (5, Some(0)));
}

#[tokio::test]
async fn a_reserved_name_is_asked_of_the_server_by_its_own_route() {
    let api = client(vec![
        ok(200, r#"{"reserved":true}"#),
        ok(200, r#"{"reserved":false}"#),
        ok(500, ""),
    ]);
    assert!(api.reserved("dora").await.unwrap());
    assert!(!api.reserved("eve").await.unwrap());
    assert!(api.reserved("eve").await.is_err());
}

#[tokio::test]
async fn a_quota_for_a_user_who_does_not_exist_yet_is_false_not_an_error() {
    let api = client(vec![
        ok(204, ""),
        ok(
            404,
            r#"{"error":"not_found","message":"no user named `ana`"}"#,
        ),
        ok(500, ""),
    ]);
    assert_eq!(api.set_quota("ana", Some(0)).await, Ok(true));
    assert_eq!(api.set_quota("ana", Some(0)).await, Ok(false));
    assert!(api.set_quota("ana", Some(0)).await.is_err());
    assert_eq!(api.http.sent.borrow()[0].1, "/v1/admin/users/ana/quota");
    assert_eq!(
        api.http.sent.borrow()[0].2.as_deref(),
        Some(r#"{"quota_bytes":0}"#)
    );
}

#[tokio::test]
async fn disabling_and_deleting_use_their_routes() {
    let api = client(vec![ok(204, ""), ok(204, "")]);
    api.disable("ana").await.unwrap();
    api.delete("ana").await.unwrap();
    assert_eq!(
        *api.http.sent.borrow(),
        [
            (
                "PUT".to_owned(),
                "/v1/admin/users/ana/disabled".to_owned(),
                Some(r#"{"disabled":true}"#.to_owned())
            ),
            ("DELETE".to_owned(), "/v1/admin/users/ana".to_owned(), None),
        ]
    );
}

#[tokio::test]
async fn a_refusal_carries_the_servers_message() {
    let api = client(vec![ok(
        400,
        r#"{"error":"malformed","message":"`ana` is not disabled: disable the user before deleting them"}"#,
    )]);
    let e = api.delete("ana").await.unwrap_err();
    assert!(
        e.0.contains("DELETE /v1/admin/users/{username} answered 400"),
        "{e}"
    );
    assert!(e.0.contains("not disabled"), "{e}");
}

#[tokio::test]
async fn a_failure_names_the_route_and_not_the_username_in_it() {
    let api = client(vec![ok(500, ""), ok(500, "")]);
    let e = api.set_quota("ana", Some(0)).await.unwrap_err();
    assert!(
        e.0.contains("PUT /v1/admin/users/{username}/quota answered 500"),
        "{e}"
    );
    assert!(!e.0.contains("ana"), "{e}");
    let e = api.reserved("ana").await.unwrap_err();
    assert!(!e.0.contains("ana"), "{e}");
}

#[tokio::test]
async fn a_token_the_route_does_not_open_is_an_error() {
    // The server answers 404 for a route no configured token opens.
    let api = client(vec![ok(
        404,
        r#"{"error":"not_found","message":"not found"}"#,
    )]);
    assert!(api.users().await.is_err());
}

#[tokio::test]
async fn an_answer_that_is_not_json_is_an_error_without_its_text() {
    let api = client(vec![ok(200, "<html>secret-looking page</html>")]);
    let e = api.users().await.unwrap_err();
    assert!(!e.0.contains("secret-looking"), "{e}");
}

#[tokio::test]
async fn a_username_the_server_would_not_accept_is_never_sent() {
    let api = client(vec![]);
    for name in ["", "Ana", "a/b", "a b", "../x", "ana?x=1"] {
        assert!(api.set_quota(name, Some(0)).await.is_err(), "{name:?}");
        assert!(api.delete(name).await.is_err(), "{name:?}");
    }
    assert!(api.http.sent.borrow().is_empty());
}

#[tokio::test]
async fn no_answer_is_an_error() {
    let api = client(vec![]);
    assert!(api.users().await.is_err());
}

/// The server's own words for a name that is taken (`klenba-rules`' `create_invite`): this
/// is the contract the client reads it by.
const TAKEN: &str =
    r#"{"error":"malformed","message":"`ana` already has an account or a pending invite"}"#;

#[tokio::test]
async fn a_name_that_is_taken_is_said_so_and_is_not_an_error() {
    let api = client(vec![ok(400, TAKEN)]);
    assert_eq!(api.invite("ana", None).await.unwrap(), Invited::Taken);
}

#[tokio::test]
async fn any_other_failure_to_invite_is_an_error() {
    for answer in [
        ok(
            400,
            r#"{"error":"malformed","message":"a username must be 3 to 32 characters"}"#,
        ),
        ok(400, "not json"),
        ok(401, TAKEN),
        ok(404, ""),
        ok(500, r#"{"error":"internal","message":"oops"}"#),
    ] {
        let api = client(vec![answer.clone()]);
        assert!(api.invite("ana", None).await.is_err(), "{answer:?}");
    }
}
