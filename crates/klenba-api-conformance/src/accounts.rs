//! Accounts and devices (the `accounts` spec).

use klenba_core::keys::{Argon2Params, RecoveryKey, create_account};
use klenba_core::{NamespaceId, UserId};
use klenba_protocol::*;

use crate::{Account, Backend, status};

fn login_request(account: &Account, key: [u8; 32]) -> LoginRequest {
    LoginRequest {
        username: account.username.clone(),
        password_auth_key: key,
        device_name: "desktop".into(),
    }
}

async fn signup_with<B: Backend>(
    server: &B,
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

fn bundle_request(username: &str, key: [u8; 32]) -> RecoverBundleRequest {
    RecoverBundleRequest {
        username: username.into(),
        recovery_auth_key: key,
    }
}

pub async fn invites_can_be_looked_up_until_used_or_expired<B: Backend>(server: B) {
    let code = server.invite("bob").await;
    let info = server.client().invite(&code).await.unwrap();
    assert_eq!(info.username, "bob");
    assert_eq!(
        status(&server.client().invite("0000").await.unwrap_err()),
        404
    );

    server.advance_clock(7 * 24 * 3600).await;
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

pub async fn invite_usernames_are_checked<B: Backend>(server: B) {
    let err = server.try_invite("Bob Smith").await.unwrap_err();
    assert!(err.contains("lowercase letters"), "{err}");
    server.signup("bob", "pw").await;
    assert!(server.try_invite("bob").await.is_err(), "has an account");
    server.invite("erin").await;
    assert!(server.try_invite("erin").await.is_err(), "pending invite");
}

pub async fn signup_checks_the_bundle_against_the_invite<B: Backend>(server: B) {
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

pub async fn the_server_stores_only_hashes_of_secrets<B: Backend>(server: B) {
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
    // Where the files cannot be read, the signup above is all this case checks.
    let Some(files) = server.stored_files() else {
        return;
    };
    let mut read = 0;
    for path in files {
        // A database's journal can come and go while other tests write.
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("{}: {e}", path.display()),
        };
        read += 1;
        for secret in &secrets {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == &secret[..]),
                "a secret appears in {}",
                path.display()
            );
        }
    }
    assert!(read > 0, "the backend keeps its data somewhere");
}

pub async fn prelogin_gives_the_real_salt_or_a_stable_fake_one<B: Backend>(server: B) {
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

pub async fn login_right_wrong_unknown_and_disabled<B: Backend>(server: B) {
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

    server.set_disabled("bob", true).await;
    let disabled = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap_err();
    assert_eq!(status(&disabled), 403);
}

pub async fn device_tokens_and_revocation<B: Backend>(server: B) {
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
    server.set_disabled("alice", true).await;
    assert_eq!(status(&alice.client.account().await.unwrap_err()), 403);
}

pub async fn password_change<B: Backend>(server: B) {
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
    // A bundle that is not a later generation: the stored one's, or an older one.
    for generation in [bundle.generation, 0] {
        let stale = klenba_core::keys::KeyBundle {
            generation,
            ..new_bundle.clone()
        };
        let err = bob
            .client
            .change_password(&request(bob.password_auth(), 1, &stale))
            .await
            .unwrap_err();
        assert_eq!(status(&err), 409, "generation {generation}");
        assert_eq!(err.code(), Some(ErrorCode::BundleConflict));
    }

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

pub async fn recovery_key_regeneration<B: Backend>(server: B) {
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

pub async fn recover_sets_a_new_password_and_keeps_other_devices<B: Backend>(server: B) {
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

/// Ten failures from one address: that address is refused even the right key until the
/// window has passed.
pub async fn ten_failures_throttle_the_address_until_the_window_passes<B: Backend>(server: B) {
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
    server.advance_clock(15 * 60).await;
    assert!(
        server
            .client()
            .login(&login_request(&bob, bob.password_auth()))
            .await
            .is_ok()
    );
}

/// Ten failures for a username, each from its own address: the right key still signs in,
/// from anywhere, and a wrong one gets 429 until the window has passed.
pub async fn failures_for_a_username_never_refuse_the_right_key<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let login_from = |address: String, key: [u8; 32]| {
        let request = server
            .http()
            .post(format!("{}/v1/login", server.url()))
            .header(server.address_header(), address)
            .json(&login_request(&bob, key));
        async move {
            let response = request.send().await.unwrap();
            let retry_after = response
                .headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap().to_owned());
            (response.status().as_u16(), retry_after)
        }
    };
    for n in 1..=10 {
        assert_eq!(login_from(format!("10.0.0.{n}"), [0; 32]).await.0, 401);
    }
    assert_eq!(
        login_from("10.0.1.1".into(), bob.password_auth()).await.0,
        200,
        "the right key, from yet another address"
    );
    assert_eq!(
        login_from("10.0.1.2".into(), [0; 32]).await,
        (429, Some("900".to_owned())),
        "a wrong key, while the username has failed too often"
    );
    server.advance_clock(15 * 60).await;
    assert_eq!(login_from("10.0.1.3".into(), [0; 32]).await.0, 401);
}

pub async fn the_recovery_key_fetches_the_bundle<B: Backend>(server: B) {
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

pub async fn wrong_recovery_keys_and_unknown_users_look_the_same<B: Backend>(server: B) {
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

/// A username no account could have, here 1 MiB long, is answered as an unknown one in
/// every call that signs in, and counts against the client's address.
pub async fn a_username_no_account_could_have_is_answered_as_unknown<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let long = "x".repeat(1 << 20);
    let login = |username: &str| LoginRequest {
        username: username.into(),
        password_auth_key: [0; 32],
        device_name: "desktop".into(),
    };
    let unknown = server.client().login(&login("nobody")).await.unwrap_err();
    let invalid = server.client().login(&login(&long)).await.unwrap_err();
    assert_eq!((status(&unknown), status(&invalid)), (401, 401));
    assert_eq!(format!("{unknown}"), format!("{invalid}"));

    let unknown = server
        .client()
        .recovery_bundle(&bundle_request("nobody", [0; 32]))
        .await
        .unwrap_err();
    let invalid = server
        .client()
        .recovery_bundle(&bundle_request(&long, [0; 32]))
        .await
        .unwrap_err();
    assert_eq!((status(&unknown), status(&invalid)), (401, 401));
    assert_eq!(format!("{unknown}"), format!("{invalid}"));

    let invalid = server
        .client()
        .recover(&RecoverRequest {
            username: long.clone(),
            recovery_auth_key: [0; 32],
            new_bundle: Vec::new(),
            new_password_auth_key: [0; 32],
            device_name: "desktop".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(status(&invalid), 401, "{invalid}");

    // Five failures so far from this address; five more make ten.
    for _ in 0..5 {
        let err = server.client().login(&login(&long)).await.unwrap_err();
        assert_eq!(status(&err), 401);
    }
    let throttled = server
        .client()
        .login(&login_request(&bob, bob.password_auth()))
        .await
        .unwrap_err();
    assert_eq!(
        status(&throttled),
        429,
        "the address is throttled, for Bob too"
    );
}

pub async fn recovery_bundle_guessing_is_throttled_and_disabled_users_refused<B: Backend>(
    server: B,
) {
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

    server.advance_clock(15 * 60).await;
    server.set_disabled("bob", true).await;
    let disabled = server
        .client()
        .recovery_bundle(&bundle_request("bob", key))
        .await
        .unwrap_err();
    assert_eq!(status(&disabled), 403);
}
