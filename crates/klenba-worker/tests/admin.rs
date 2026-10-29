//! `klenba admin` against the Worker under Miniflare: the code the command runs, with the
//! admin token kept in the keystore's memory mode.

mod common;

use std::sync::Arc;

use common::{namespace, worker};
use klenba_client::ErrorKind;
use klenba_client::admin::Admin;
use klenba_client::api::Client;
use klenba_client::keystore::{MemoryKeyStore, TokenStore};
use klenba_client::prompt::ScriptedPrompt;
use klenba_core::keys::{Argon2Params, create_account};
use klenba_protocol::SignupRequest;

/// The owner, at the terminal: answers only the admin token question.
fn owner() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
    ScriptedPrompt::new(|label, _| label.starts_with("Admin token").then(common::admin_token))
}

/// Nobody there: any question stops the command.
fn nobody() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
    ScriptedPrompt::new(|_, _| None)
}

/// Signs a new user up with an invite code: their device, signed in.
async fn signup(base: &str, code: &str) -> Client {
    let client = Client::with_http(base, common::client()).unwrap();
    let info = client.invite(code).await.unwrap();
    let keys =
        create_account(info.user_id, info.namespace_id, "pw", Argon2Params::MINIMUM).unwrap();
    let session = client
        .signup(&SignupRequest {
            invite_code: code.to_owned(),
            bundle: keys.bundle.encode(),
            password_auth_key: *keys.password_auth_key.as_bytes(),
            recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    client.with_token(session.device_token)
}

fn last<F: FnMut(&str, &[String]) -> Option<String>>(prompt: &ScriptedPrompt<F>) -> &str {
    prompt.said.last().unwrap()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_owners_commands() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let tokens = MemoryKeyStore::default();
    let mut prompt = owner();
    let admin = Admin::connect_with(
        common::api_client(&base),
        Arc::new(tokens.clone()),
        &mut prompt,
    )
    .await
    .unwrap();
    assert_eq!(prompt.asked, vec![format!("Admin token for {base}: ")]);
    assert!(tokens.load_token(&base).unwrap().is_some(), "kept");

    admin.users(&mut prompt).await.unwrap();
    assert_eq!(
        last(&prompt),
        "No users yet. Create one with `klenba admin invite <username>`."
    );

    admin.invite("bob", &mut prompt).await.unwrap();
    let code = prompt.said.pop().unwrap();
    assert!(
        last(&prompt).starts_with("Invite for bob (valid until "),
        "{}",
        prompt.transcript()
    );
    let bob = signup(&base, &code).await;
    admin.users(&mut prompt).await.unwrap();
    assert_eq!(
        last(&prompt),
        "bob                      active   0 B of unlimited, 1 device"
    );

    admin.set_quota("bob", "10GiB", &mut prompt).await.unwrap();
    assert_eq!(last(&prompt), "Quota for bob set to 10.0 GiB.");
    admin.users(&mut prompt).await.unwrap();
    assert_eq!(
        last(&prompt),
        "bob                      active   0 B of 10.0 GiB, 1 device"
    );
    admin
        .set_quota("bob", "unlimited", &mut prompt)
        .await
        .unwrap();
    assert_eq!(last(&prompt), "bob now has no quota.");

    admin.set_disabled("bob", true, &mut prompt).await.unwrap();
    assert_eq!(last(&prompt), "Disabled bob.");
    admin.users(&mut prompt).await.unwrap();
    assert!(last(&prompt).contains(" disabled "), "{}", last(&prompt));
    assert_eq!(bob.account().await.unwrap_err().status(), Some(403));
    admin.set_disabled("bob", false, &mut prompt).await.unwrap();
    assert_eq!(last(&prompt), "Enabled bob.");
    assert_eq!(bob.account().await.unwrap().username, "bob");

    // What is refused says why.
    let e = admin
        .set_disabled("nobody", true, &mut prompt)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("no user named `nobody`"), "{e}");
    let e = admin
        .set_quota("bob", "lots", &mut prompt)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Usage);

    // The next command uses the kept token without asking.
    let mut quiet = nobody();
    let again = Admin::connect_with(common::api_client(&base), Arc::new(tokens), &mut quiet)
        .await
        .unwrap();
    again.users(&mut quiet).await.unwrap();
    assert!(quiet.asked.is_empty());
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_refused_token_is_forgotten() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let tokens = MemoryKeyStore::default();
    tokens.save_token(&base, "not-the-admin-token").unwrap();

    let mut quiet = nobody();
    let admin = Admin::connect_with(
        common::api_client(&base),
        Arc::new(tokens.clone()),
        &mut quiet,
    )
    .await
    .unwrap();
    let e = admin.users(&mut quiet).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert!(e.to_string().contains("forgotten"), "{e}");
    assert!(tokens.load_token(&base).unwrap().is_none());

    // So the next command asks for it again.
    let mut prompt = owner();
    let admin = Admin::connect_with(
        common::api_client(&base),
        Arc::new(tokens.clone()),
        &mut prompt,
    )
    .await
    .unwrap();
    admin.users(&mut prompt).await.unwrap();
    assert_eq!(prompt.asked.len(), 1);
    assert!(tokens.load_token(&base).unwrap().is_some());
}

/// The hosted service gives each customer their plan's size from the start: the invite
/// carries the quota, as a quota cannot be set on a user who does not exist yet.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_invite_carries_the_quota_of_its_user() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let http = common::client();
    let sent = http
        .post(format!("{base}/v1/admin/invites"))
        .bearer_auth(common::provisioning_token())
        .json(&serde_json::json!({ "username": "bob", "quota_bytes": 100_000_000_000u64 }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 200);
    let code = sent.json::<serde_json::Value>().await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    signup(&base, &code).await;

    let users = http
        .get(format!("{base}/v1/admin/users"))
        .bearer_auth(common::provisioning_token())
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(users["users"][0]["username"], "bob");
    assert_eq!(users["users"][0]["quota_bytes"], 100_000_000_000u64);
}

/// The hosted service asks whether a name can be given out before a customer pays, and a
/// name held by an invite nobody has used yet is not free: it is not in the users' list.
#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_name_held_by_an_unused_invite_is_reserved() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let http = common::client();
    let reserved = |name: &'static str| {
        let http = http.clone();
        let url = format!("{base}/v1/admin/users/{name}/reserved");
        async move {
            let answer = http
                .get(url)
                .bearer_auth(common::provisioning_token())
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status(), 200);
            answer.json::<serde_json::Value>().await.unwrap()["reserved"]
                .as_bool()
                .unwrap()
        }
    };
    assert!(!reserved("bob").await, "nobody has the name");
    let sent = http
        .post(format!("{base}/v1/admin/invites"))
        .bearer_auth(common::provisioning_token())
        .json(&serde_json::json!({ "username": "bob" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 200);
    let code = sent.json::<serde_json::Value>().await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reserved("bob").await, "an unused invite holds the name");
    assert!(!reserved("alice").await, "another name is still free");
    signup(&base, &code).await;
    assert!(reserved("bob").await, "an account holds the name");
}
