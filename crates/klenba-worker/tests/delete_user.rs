//! Deleting a user and the scoped admin tokens (the `server-admin` spec, "User deletion"
//! and "Scoped admin credentials"), through the real admin routes of a test instance
//! under Miniflare.

mod common;

use common::OnWorker;
use klenba_api_conformance::Backend;
use reqwest::Method;
use serde_json::json;

const DELETE_BOB: &str = "/v1/admin/users/bob";

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn each_scoped_token_opens_only_its_routes() {
    let server = OnWorker::new().await;
    if server.worker.is_deployed() {
        return;
    }
    let provisioning = common::provisioning_token();
    let deletion = common::deletion_token();
    let invite = json!({ "username": "bob" });
    let disabled = json!({ "disabled": true });
    let route = |path: &str| path.to_owned();
    // (token, method, path, body, allowed)
    let cases = [
        (
            &provisioning,
            Method::POST,
            route("/v1/admin/invites"),
            &invite,
            true,
        ),
        (
            &provisioning,
            Method::GET,
            route("/v1/admin/users"),
            &json!(null),
            true,
        ),
        (
            &provisioning,
            Method::PUT,
            route("/v1/admin/users/bob/disabled"),
            &disabled,
            false,
        ),
        (
            &provisioning,
            Method::DELETE,
            route(DELETE_BOB),
            &json!(null),
            false,
        ),
        (
            &provisioning,
            Method::GET,
            route("/v1/admin/backups"),
            &json!(null),
            false,
        ),
        (
            &deletion,
            Method::POST,
            route("/v1/admin/invites"),
            &invite,
            false,
        ),
        (
            &deletion,
            Method::GET,
            route("/v1/admin/users"),
            &json!(null),
            false,
        ),
        (
            &deletion,
            Method::PUT,
            route("/v1/admin/users/bob/disabled"),
            &disabled,
            true,
        ),
        (
            &deletion,
            Method::GET,
            route("/v1/admin/backups"),
            &json!(null),
            false,
        ),
    ];
    for (token, method, path, body, allowed) in cases {
        let (status, _) = server
            .admin_with(token.clone(), method.clone(), &path, body.clone())
            .await;
        let opened = status != 401 && status != 403;
        assert_eq!(opened, allowed, "{method} {path} answered {status}");
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn deleting_a_user_removes_them_and_their_chunks() {
    let server = OnWorker::new().await;
    let bob = server.signup("bob", "pw").await;
    let (id, envelope) = bob.encrypt_file(b"a file that is deleted").remove(0);
    let ns = bob.namespace_id;
    bob.client.upload_chunk(ns, id, envelope).await.unwrap();
    assert!(bob.client.download_chunk(ns, id).await.is_ok());
    let nothing = json!(null);
    let deletion = common::deletion_token();

    // A working account is refused: disabling comes first.
    let (status, answer) = server
        .admin_with(
            deletion.clone(),
            Method::DELETE,
            DELETE_BOB,
            nothing.clone(),
        )
        .await;
    assert_eq!(status, 400, "{answer}");
    assert!(answer["message"].as_str().unwrap().contains("disable"));

    let (status, _) = server
        .admin_with(
            deletion.clone(),
            Method::PUT,
            "/v1/admin/users/bob/disabled",
            json!({ "disabled": true }),
        )
        .await;
    assert_eq!(status, 204);
    let (status, answer) = server
        .admin_with(
            deletion.clone(),
            Method::DELETE,
            DELETE_BOB,
            nothing.clone(),
        )
        .await;
    assert_eq!(status, 204, "{answer}");

    // Their device and their chunks are gone, and the username is free again.
    assert!(bob.client.download_chunk(ns, id).await.is_err());
    let (status, _) = server
        .admin_with(deletion, Method::DELETE, DELETE_BOB, nothing)
        .await;
    assert_eq!(status, 404, "deleting twice");
    server
        .try_invite("bob")
        .await
        .expect("the username is free");
}
