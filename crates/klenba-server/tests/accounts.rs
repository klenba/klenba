//! Accounts and devices over real HTTP (the `accounts` spec).

mod common;

use common::{Account, ServerExt, TestServer};
use klenba_core::keys::{Argon2Params, RecoveryKey, create_account};
use klenba_core::{NamespaceId, UserId};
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

// ---- 6.1 Invites ----------------------------------------------------------------------

#[tokio::test]
async fn invites_can_be_looked_up_until_used_or_expired() {
    let server = TestServer::start().await;
    let code = server.invite("bob").await;
    let info = server.client().invite(&code).await.unwrap();
    assert_eq!(info.username, "bob");
    assert_eq!(
        status(&server.client().invite("0000").await.unwrap_err()),
        404
    );

    server.clock.advance(7 * 24 * 3600);
    assert_eq!(
        status(&server.client().invite(&code).await.unwrap_err()),
        404,
        "expired"
    );

    let code = server.invite("dave").await;
    server.redeem(&code, "pw").await;
    assert_eq!(
        status(&server.client().invite(&code).await.unwrap_err()),
        404,
        "used"
    );
}

#[tokio::test]
async fn invite_usernames_are_checked() {
    let server = TestServer::start().await;
    let store = &server.state.store;
    let now = server.clock.now();
    let err = klenba_server::admin::invite(store, "Bob Smith", now)
        .await
        .unwrap_err();
    assert!(err.contains("lowercase letters"), "{err}");
    server.signup("bob", "pw").await;
    assert!(
        klenba_server::admin::invite(store, "bob", now)
            .await
            .is_err(),
        "has an account"
    );
    server.invite("erin").await;
    assert!(
        klenba_server::admin::invite(store, "erin", now)
            .await
            .is_err(),
        "pending invite"
    );
}

// ---- 6.2 Signup -----------------------------------------------------------------------

async fn signup_with(
    server: &TestServer,
    code: &str,
    bundle: Vec<u8>,
) -> Result<DeviceSession, klenba_client::api::ApiError> {
    server
        .client()
        .signup(&SignupRequest {
            invite_code: code.into(),
            bundle,
            password_auth_key: [1; 32],
            recovery_auth_key: [2; 32],
            device_name: "laptop".into(),
        })
        .await
}

#[tokio::test]
async fn signup_checks_the_bundle_against_the_invite() {
    let server = TestServer::start().await;
    let code = server.invite("bob").await;
    let info = server.client().invite(&code).await.unwrap();

    let other_user = create_account(
        UserId::random(),
        info.namespace_id,
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    assert_eq!(
        status(
            &signup_with(&server, &code, other_user.bundle.encode())
                .await
                .unwrap_err()
        ),
        400
    );

    let other_ns = create_account(
        info.user_id,
        NamespaceId::random(),
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    assert_eq!(
        status(
            &signup_with(&server, &code, other_ns.bundle.encode())
                .await
                .unwrap_err()
        ),
        400
    );

    let mut weak = create_account(info.user_id, info.namespace_id, "pw", Argon2Params::MINIMUM)
        .unwrap()
        .bundle;
    weak.password.params.memory_kib = 1024;
    assert_eq!(
        status(
            &signup_with(&server, &code, weak.encode())
                .await
                .unwrap_err()
        ),
        400
    );

    assert_eq!(
        status(
            &signup_with(&server, &code, vec![1, 2, 3])
                .await
                .unwrap_err()
        ),
        400
    );

    // Nothing was created by the failures, and the invite still works.
    let good =
        create_account(info.user_id, info.namespace_id, "pw", Argon2Params::MINIMUM).unwrap();
    let session = signup_with(&server, &code, good.bundle.encode())
        .await
        .unwrap();
    let account = server
        .client()
        .with_token(&session.device_token)
        .account()
        .await
        .unwrap();
    assert_eq!(account.username, "bob");
    assert_eq!(account.bundle_rev, 1);
    assert_eq!(account.usage_bytes, 0);
    assert_eq!(
        account.mounts,
        vec![Mount {
            namespace_id: info.namespace_id,
            path: "/".into()
        }]
    );

    // The invite is now used.
    assert_eq!(
        status(
            &signup_with(&server, &code, good.bundle.encode())
                .await
                .unwrap_err()
        ),
        404
    );
}

#[tokio::test]
async fn the_server_stores_only_hashes_of_secrets() {
    let server = TestServer::start().await;
    let code = server.invite("bob").await;
    let info = server.client().invite(&code).await.unwrap();
    let keys =
        create_account(info.user_id, info.namespace_id, "pw", Argon2Params::MINIMUM).unwrap();
    let session = server
        .client()
        .signup(&SignupRequest {
            invite_code: code.clone(),
            bundle: keys.bundle.encode(),
            password_auth_key: *keys.password_auth_key.as_bytes(),
            recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();

    let secrets: Vec<Vec<u8>> = vec![
        keys.password_auth_key.as_bytes().to_vec(),
        keys.recovery_auth_key.as_bytes().to_vec(),
        session.device_token.as_bytes().to_vec(),
        code.as_bytes().to_vec(),
    ];
    for entry in std::fs::read_dir(server.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        for secret in &secrets {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == &secret[..]),
                "a secret appears in {}",
                path.display()
            );
        }
    }
}

// ---- 6.3 Prelogin and login -----------------------------------------------------------

#[tokio::test]
async fn prelogin_gives_the_real_salt_or_a_stable_fake_one() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let real = server.client().prelogin("bob").await.unwrap();
    assert_eq!(real.salt, bob.bundle().password.salt);
    assert_eq!(real.memory_kib, Argon2Params::MINIMUM.memory_kib);

    let ghost1 = server.client().prelogin("ghost").await.unwrap();
    let ghost2 = server.client().prelogin("ghost").await.unwrap();
    assert_eq!(ghost1, ghost2);
    assert_ne!(ghost1.salt, real.salt);
    let d = Argon2Params::DEFAULT;
    assert_eq!(
        (ghost1.memory_kib, ghost1.iterations, ghost1.parallelism),
        (d.memory_kib, d.iterations, d.parallelism)
    );
}

#[tokio::test]
async fn login_right_wrong_unknown_and_disabled() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let ok = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap();
    assert_eq!(ok.bundle, bob.bundle().encode());
    assert_eq!(ok.bundle_rev, 1);
    assert!(
        server
            .client()
            .with_token(ok.device_token)
            .account()
            .await
            .is_ok()
    );

    let wrong = server
        .client()
        .login(&login_request(&bob, [0; 32]))
        .await
        .unwrap_err();
    let mut unknown_req = login_request(&bob, [0; 32]);
    unknown_req.username = "nobody".into();
    let unknown = server.client().login(&unknown_req).await.unwrap_err();
    assert_eq!(status(&wrong), 401);
    assert_eq!(status(&unknown), 401);
    assert_eq!(
        format!("{wrong}"),
        format!("{unknown}"),
        "same response either way"
    );

    klenba_server::admin::set_disabled(&server.state.store, "bob", true)
        .await
        .unwrap();
    let disabled = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap_err();
    assert_eq!(status(&disabled), 403);
}

// ---- 6.4 Device tokens and devices ----------------------------------------------------

#[tokio::test]
async fn device_tokens_and_revocation() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let alice = server.signup("alice", "pw").await;

    assert_eq!(
        status(&server.client().account().await.unwrap_err()),
        401,
        "no token"
    );
    assert_eq!(
        status(
            &server
                .client()
                .with_token("garbage")
                .account()
                .await
                .unwrap_err()
        ),
        401
    );

    let desktop = server.login(&bob, "desktop").await;
    let devices = bob.client.devices().await.unwrap().devices;
    assert_eq!(devices.len(), 2);
    let laptop_info = devices.iter().find(|d| d.current).unwrap();
    assert_eq!(laptop_info.name, "laptop");
    let desktop_id = devices.iter().find(|d| !d.current).unwrap().device_id;

    // Revoking a lost laptop from another device.
    bob.client.revoke_device(desktop_id).await.unwrap();
    assert_eq!(status(&desktop.account().await.unwrap_err()), 401);
    assert!(bob.client.account().await.is_ok());

    // Someone else's device: 404, and it keeps working.
    let err = bob
        .client
        .revoke_device(alice.session.device_id)
        .await
        .unwrap_err();
    assert_eq!(status(&err), 404);
    assert!(alice.client.account().await.is_ok());

    // Revoking yourself.
    bob.client
        .revoke_device(bob.session.device_id)
        .await
        .unwrap();
    assert_eq!(status(&bob.client.account().await.unwrap_err()), 401);

    // A disabled user's devices get 403.
    klenba_server::admin::set_disabled(&server.state.store, "alice", true)
        .await
        .unwrap();
    assert_eq!(status(&alice.client.account().await.unwrap_err()), 403);
}

// ---- 6.5 Account, password and recovery-key changes -----------------------------------

#[tokio::test]
async fn password_change() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "old password").await;
    let bundle = bob.bundle();
    let master = bundle
        .unlock_with_password(&bundle.password_keys("old password").unwrap())
        .unwrap();
    let (new_bundle, new_auth) = bundle
        .change_password(&master, "new password", Argon2Params::MINIMUM)
        .unwrap();
    let request =
        |current: [u8; 32], rev: u64, new: &klenba_core::keys::KeyBundle| PasswordChangeRequest {
            current_password_auth_key: current,
            bundle_rev: rev,
            new_bundle: new.encode(),
            new_password_auth_key: *new_auth.as_bytes(),
        };

    // A stolen device without the password.
    let err = bob
        .client
        .change_password(&request([9; 32], 1, &new_bundle))
        .await
        .unwrap_err();
    assert_eq!(status(&err), 401);
    // A bundle touching another slot.
    let (other_slot, _, _) = bundle.regenerate_recovery_key(&master).unwrap();
    let err = bob
        .client
        .change_password(&request(bob.password_auth(), 1, &other_slot))
        .await
        .unwrap_err();
    assert_eq!(status(&err), 400);
    // An out-of-date revision.
    let err = bob
        .client
        .change_password(&request(bob.password_auth(), 7, &new_bundle))
        .await
        .unwrap_err();
    assert_eq!(status(&err), 409);
    assert_eq!(err.code(), Some(ErrorCode::BundleConflict));

    let updated = bob
        .client
        .change_password(&request(bob.password_auth(), 1, &new_bundle))
        .await
        .unwrap();
    assert_eq!(updated.bundle_rev, 2);
    assert_eq!(
        bob.client.account().await.unwrap().bundle,
        new_bundle.encode()
    );
    assert!(
        server
            .client()
            .login(&login_request(&bob, *new_auth.as_bytes()))
            .await
            .is_ok()
    );
    assert_eq!(
        status(
            &server
                .client()
                .login(&login_request(&bob, bob.password_auth()))
                .await
                .unwrap_err()
        ),
        401
    );
}

#[tokio::test]
async fn recovery_key_regeneration() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let bundle = bob.bundle();
    let master = bundle
        .unlock_with_recovery_key(&bob.keys.recovery_key)
        .unwrap();
    let (new_bundle, new_key, new_auth) = bundle.regenerate_recovery_key(&master).unwrap();
    let updated = bob
        .client
        .change_recovery_key(&RecoveryKeyChangeRequest {
            current_password_auth_key: bob.password_auth(),
            bundle_rev: 1,
            new_bundle: new_bundle.encode(),
            new_recovery_auth_key: *new_auth.as_bytes(),
        })
        .await
        .unwrap();
    assert_eq!(updated.bundle_rev, 2);

    let (reset, reset_auth) = new_bundle
        .reset_password(&new_key, "fresh", Argon2Params::MINIMUM)
        .unwrap();
    let recover = |key: &RecoveryKey, device: &str| RecoverRequest {
        username: "bob".into(),
        recovery_auth_key: *key.auth_key().as_bytes(),
        new_bundle: reset.encode(),
        new_password_auth_key: *reset_auth.as_bytes(),
        device_name: device.into(),
    };
    let old = server
        .client()
        .recover(&recover(&bob.keys.recovery_key, "a"))
        .await
        .unwrap_err();
    assert_eq!(status(&old), 401, "the old recovery key no longer works");
    assert!(
        server
            .client()
            .recover(&recover(&new_key, "b"))
            .await
            .is_ok()
    );
}

// ---- 6.6 Recover -------------------------------------------------------------------------

#[tokio::test]
async fn recover_sets_a_new_password_and_keeps_other_devices() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "forgotten").await;
    let bundle = bob.bundle();
    let (reset, auth) = bundle
        .reset_password(&bob.keys.recovery_key, "fresh", Argon2Params::MINIMUM)
        .unwrap();
    let mut request = RecoverRequest {
        username: "bob".into(),
        recovery_auth_key: [0; 32],
        new_bundle: reset.encode(),
        new_password_auth_key: *auth.as_bytes(),
        device_name: "new laptop".into(),
    };
    assert_eq!(
        status(&server.client().recover(&request).await.unwrap_err()),
        401
    );

    request.recovery_auth_key = *bob.keys.recovery_key.auth_key().as_bytes();
    let session = server.client().recover(&request).await.unwrap();
    assert!(
        server
            .client()
            .with_token(session.device_token)
            .account()
            .await
            .is_ok()
    );
    assert!(
        bob.client.account().await.is_ok(),
        "other devices stay signed in"
    );
    assert!(
        server
            .client()
            .login(&login_request(&bob, *auth.as_bytes()))
            .await
            .is_ok()
    );
    assert_eq!(
        status(
            &server
                .client()
                .login(&login_request(&bob, bob.password_auth()))
                .await
                .unwrap_err()
        ),
        401
    );
}

// ---- 6.7 Throttling -----------------------------------------------------------------------

#[tokio::test]
async fn ten_failures_throttle_the_username_until_the_window_passes() {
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
    let err = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap_err();
    assert_eq!(status(&err), 429);
    match err {
        klenba_client::api::ApiError::Status { retry_after, .. } => {
            assert_eq!(retry_after, Some(900))
        }
        other => panic!("{other}"),
    }
    server.clock.advance(15 * 60);
    assert!(
        server
            .client()
            .login(&login_request(&bob, bob.password_auth()))
            .await
            .is_ok()
    );
}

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

// ---- Recovery bundle ---------------------------------------------------------------------

fn bundle_request(username: &str, key: [u8; 32]) -> RecoverBundleRequest {
    RecoverBundleRequest {
        username: username.into(),
        recovery_auth_key: key,
    }
}

#[tokio::test]
async fn the_recovery_key_fetches_the_bundle() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let key = *bob.keys.recovery_key.auth_key().as_bytes();
    let response = server
        .client()
        .recovery_bundle(&bundle_request("bob", key))
        .await
        .unwrap();
    assert_eq!(response.bundle, bob.bundle().encode());
    assert_eq!(response.bundle_rev, 1);
    // What a recovering device then does with it: reset the password.
    let bundle = klenba_core::keys::KeyBundle::decode(&response.bundle).unwrap();
    assert!(
        bundle
            .unlock_with_recovery_key(&bob.keys.recovery_key)
            .is_ok()
    );
}

#[tokio::test]
async fn wrong_recovery_keys_and_unknown_users_look_the_same() {
    let server = TestServer::start().await;
    server.signup("bob", "pw").await;
    let wrong = server
        .client()
        .recovery_bundle(&bundle_request("bob", [0; 32]))
        .await
        .unwrap_err();
    let unknown = server
        .client()
        .recovery_bundle(&bundle_request("nobody", [0; 32]))
        .await
        .unwrap_err();
    assert_eq!((status(&wrong), status(&unknown)), (401, 401));
    assert_eq!(format!("{wrong}"), format!("{unknown}"));
}

#[tokio::test]
async fn recovery_bundle_guessing_is_throttled_and_disabled_users_refused() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let key = *bob.keys.recovery_key.auth_key().as_bytes();
    for _ in 0..10 {
        let err = server
            .client()
            .recovery_bundle(&bundle_request("bob", [0; 32]))
            .await
            .unwrap_err();
        assert_eq!(status(&err), 401);
    }
    let throttled = server
        .client()
        .recovery_bundle(&bundle_request("bob", key))
        .await
        .unwrap_err();
    assert_eq!(status(&throttled), 429);

    server.clock.advance(15 * 60);
    klenba_server::admin::set_disabled(&server.state.store, "bob", true)
        .await
        .unwrap();
    let disabled = server
        .client()
        .recovery_bundle(&bundle_request("bob", key))
        .await
        .unwrap_err();
    assert_eq!(status(&disabled), 403);
}
