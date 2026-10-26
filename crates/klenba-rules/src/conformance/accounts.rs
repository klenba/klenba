//! The accounts suite: invites, users, devices, mounts and who owns each namespace.

use super::*;

fn user(n: u8) -> UserRow {
    UserRow {
        id: UserId::from_bytes([n; 16]),
        username: format!("user{n}"),
        disabled: false,
        quota_bytes: None,
        created_at: 100,
        password_verifier: [1; 32],
        recovery_verifier: [2; 32],
        bundle: vec![9, 9],
        bundle_rev: 1,
    }
}

fn device(n: u8, user: UserId, created_at: i64) -> DeviceRow {
    DeviceRow {
        id: DeviceId::from_bytes([n; 16]),
        user_id: user,
        name: format!("device{n}"),
        token_hash: [n; 32],
        created_at,
        last_seen_at: created_at,
    }
}

pub async fn reachable<S: AccountStore>(store: S) {
    store.read_accounts().await.unwrap().ping().await.unwrap();
}

pub async fn invites_and_users<S: AccountStore>(store: S) {
    let mut tx = store.write_accounts().await.unwrap();
    let invite = InviteRow {
        code_hash: [3; 32],
        username: "bob".into(),
        user_id: UserId::from_bytes([4; 16]),
        namespace_id: NamespaceId::from_bytes([5; 16]),
        created_at: 10,
        expires_at: 20,
        used_at: None,
        quota_bytes: Some(1_000),
    };
    tx.insert_invite(&invite).await.unwrap();
    assert_eq!(tx.invite(&[3; 32]).await.unwrap(), Some(invite.clone()));
    assert_eq!(tx.invite(&[4; 32]).await.unwrap(), None);
    assert!(tx.username_reserved("bob", 15).await.unwrap());
    assert!(
        !tx.username_reserved("bob", 25).await.unwrap(),
        "expired invite"
    );
    tx.mark_invite_used(&[3; 32], 16).await.unwrap();
    assert_eq!(
        tx.invite(&[3; 32]).await.unwrap().unwrap().used_at,
        Some(16)
    );
    assert!(
        !tx.username_reserved("bob", 17).await.unwrap(),
        "used invite"
    );

    let u = user(1);
    tx.insert_user(&u).await.unwrap();
    assert!(tx.username_reserved("user1", 0).await.unwrap());
    assert_eq!(tx.user(u.id).await.unwrap(), Some(u.clone()));
    assert_eq!(tx.user_by_username("user1").await.unwrap(), Some(u.clone()));
    assert_eq!(tx.user_by_username("nobody").await.unwrap(), None);

    tx.update_bundle(u.id, &[8], 2, Some([6; 32]), None)
        .await
        .unwrap();
    let updated = tx.user(u.id).await.unwrap().unwrap();
    assert_eq!((updated.bundle, updated.bundle_rev), (vec![8], 2));
    assert_eq!(
        (updated.password_verifier, updated.recovery_verifier),
        ([6; 32], [2; 32])
    );
    tx.update_bundle(u.id, &[7], 3, None, Some([5; 32]))
        .await
        .unwrap();
    let updated = tx.user(u.id).await.unwrap().unwrap();
    assert_eq!(
        (updated.password_verifier, updated.recovery_verifier),
        ([6; 32], [5; 32])
    );

    assert!(tx.set_disabled("user1", true).await.unwrap());
    assert!(!tx.set_disabled("nobody", true).await.unwrap());
    assert!(tx.set_quota("user1", Some(1000)).await.unwrap());
    assert!(!tx.set_quota("nobody", Some(1000)).await.unwrap());
    let got = tx.user(u.id).await.unwrap().unwrap();
    assert!(got.disabled);
    assert_eq!(got.quota_bytes, Some(1000));
    tx.set_quota("user1", None).await.unwrap();
    assert_eq!(tx.user(u.id).await.unwrap().unwrap().quota_bytes, None);
    tx.commit().await.unwrap();
}

pub async fn devices<S: AccountStore>(store: S) {
    let u = user(1);
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_user(&u).await.unwrap();
    let (laptop, desktop) = (device(9, u.id, 50), device(8, u.id, 60));
    tx.insert_device(&desktop).await.unwrap();
    tx.insert_device(&laptop).await.unwrap();
    assert_eq!(
        tx.device_by_token(&[9; 32]).await.unwrap(),
        Some(laptop.clone())
    );
    assert_eq!(tx.device_by_token(&[1; 32]).await.unwrap(), None);
    assert_eq!(
        tx.devices(u.id).await.unwrap(),
        vec![laptop.clone(), desktop.clone()],
        "oldest first"
    );
    tx.touch_device(laptop.id, 70).await.unwrap();
    assert_eq!(tx.devices(u.id).await.unwrap()[0].last_seen_at, 70);
    assert!(
        !tx.delete_device(UserId::from_bytes([2; 16]), laptop.id)
            .await
            .unwrap(),
        "only the owner's"
    );
    assert!(tx.delete_device(u.id, laptop.id).await.unwrap());
    assert!(!tx.delete_device(u.id, laptop.id).await.unwrap());
    assert_eq!(tx.device_by_token(&[9; 32]).await.unwrap(), None);
    assert_eq!(tx.devices(u.id).await.unwrap(), vec![desktop]);
    tx.commit().await.unwrap();
}

pub async fn namespaces_and_mounts<S: AccountStore>(store: S) {
    let (alice, home) = user_with_namespace(&store, 1).await;
    let (bob, _) = user_with_namespace(&store, 2).await;
    let extra = NamespaceId::from_bytes([50; 16]);
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_namespace(extra, alice).await.unwrap();
    tx.insert_mount(alice, extra, "/extra").await.unwrap();
    tx.insert_device(&device(3, alice, 10)).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.read_accounts().await.unwrap();
    assert_eq!(
        tx.mounts(alice).await.unwrap(),
        vec![(home, "/".to_string()), (extra, "/extra".to_string())]
    );
    assert_eq!(tx.namespace_owner(extra).await.unwrap(), Some(alice));
    assert_eq!(
        tx.namespace_owner(NamespaceId::from_bytes([0; 16]))
            .await
            .unwrap(),
        None
    );
    let mut owned = vec![home, extra];
    owned.sort();
    assert_eq!(tx.owned_namespaces(alice).await.unwrap(), owned);
    assert_eq!(tx.owned_namespaces(bob).await.unwrap().len(), 1);
    assert_eq!(
        tx.owned_namespaces(UserId::from_bytes([9; 16]))
            .await
            .unwrap(),
        vec![]
    );
    let mut all = tx.namespaces().await.unwrap();
    all.sort();
    assert_eq!(all.len(), 3);
    assert!(owned.iter().all(|ns| all.contains(ns)));

    let listings = tx.user_listings().await.unwrap();
    assert_eq!(
        listings
            .iter()
            .map(|l| (l.id, l.username.as_str(), l.devices))
            .collect::<Vec<_>>(),
        vec![(alice, "user1", 1), (bob, "user2", 0)]
    );
}

pub async fn writes_are_serialized<S: AccountStore>(store: S) {
    let (user, _) = user_with_namespace(&store, 1).await;
    // Many writers each read a value, then store one more. Serialized writers never
    // lose an increment.
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            let mut tx = store.write_accounts().await.unwrap();
            let before = tx.user(user).await.unwrap().unwrap().quota_bytes;
            tokio::task::yield_now().await;
            let after = before.unwrap_or(0) + 1;
            tx.set_quota("user1", Some(after)).await.unwrap();
            tx.commit().await.unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let mut tx = store.read_accounts().await.unwrap();
    assert_eq!(tx.user(user).await.unwrap().unwrap().quota_bytes, Some(20));
}

pub async fn uncommitted_writes_roll_back<S: AccountStore>(store: S) {
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_user(&user(1)).await.unwrap();
    drop(tx);
    let mut read = store.read_accounts().await.unwrap();
    assert_eq!(read.user_by_username("user1").await.unwrap(), None);
}

pub async fn failed_sign_ins_are_kept_per_key<S: AccountStore>(store: S) {
    let mut tx = store.write_accounts().await.unwrap();
    for at in 100..=104 {
        tx.record_auth_failure("user:bob", at).await.unwrap();
    }
    tx.record_auth_failure("ip:203.0.113.5", 100).await.unwrap();
    tx.commit().await.unwrap();

    let mut read = store.read_accounts().await.unwrap();
    assert_eq!(
        read.auth_failures("user:bob", 101).await.unwrap(),
        vec![102, 103, 104],
        "those after the time given, oldest first"
    );
    assert_eq!(
        read.auth_failures("ip:203.0.113.5", 0).await.unwrap(),
        vec![100]
    );
    assert!(
        read.auth_failures("user:alice", 0)
            .await
            .unwrap()
            .is_empty()
    );
    drop(read);

    let mut tx = store.write_accounts().await.unwrap();
    tx.forget_auth_failures(102).await.unwrap();
    tx.commit().await.unwrap();
    let mut read = store.read_accounts().await.unwrap();
    assert_eq!(
        read.auth_failures("user:bob", 0).await.unwrap(),
        vec![103, 104],
        "only the old are forgotten"
    );
    assert!(
        read.auth_failures("ip:203.0.113.5", 0)
            .await
            .unwrap()
            .is_empty()
    );
}

// ---- The accounts service over the store --------------------------------------------

use std::net::IpAddr;

use klenba_core::keys::{Argon2Params, KeyBundle, NewAccount, create_account};
use klenba_protocol::{
    DeviceSession, ErrorCode, LoginRequest, PasswordChangeRequest, RecoverBundleRequest,
    RecoverRequest, RecoveryKeyChangeRequest, SignupRequest,
};

use crate::accounts::{
    OwnerQuota, authenticate, change_password, change_recovery_key, create_invite, invite_info,
    login, namespace_quota, namespaces, owned_namespaces, prelogin, recover, recovery_bundle,
    revoke_device, signup,
};
use crate::throttle::WINDOW_SECS;

/// A signup request for the invite `code`, as a client would make it.
pub async fn signup_request<S: AccountStore>(
    store: &S,
    code: &str,
) -> (SignupRequest, UserId, NamespaceId) {
    let invite = invite_info(store, code, 0).await.unwrap();
    let keys = create_account(
        invite.user_id,
        invite.namespace_id,
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let request = SignupRequest {
        invite_code: code.to_owned(),
        bundle: keys.bundle.encode(),
        password_auth_key: *keys.password_auth_key.as_bytes(),
        recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
        device_name: "laptop".into(),
    };
    (request, invite.user_id, invite.namespace_id)
}

pub async fn owners_and_their_quota<S: AccountStore>(store: S) {
    let (alice, home) = user_with_namespace(&store, 1).await;
    let (_, bobs) = user_with_namespace(&store, 2).await;
    let extra = NamespaceId::from_bytes([50; 16]);
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_namespace(extra, alice).await.unwrap();
    tx.commit().await.unwrap();

    let mut all = namespaces(&store).await.unwrap();
    all.sort();
    let mut expected = vec![home, bobs, extra];
    expected.sort();
    assert_eq!(all, expected);
    let mut owned = vec![home, extra];
    owned.sort();
    assert_eq!(owned_namespaces(&store, alice).await.unwrap(), owned);

    assert_eq!(namespace_quota(&store, home).await.unwrap(), None);
    let mut tx = store.write_accounts().await.unwrap();
    tx.set_quota("user1", Some(50)).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        namespace_quota(&store, home).await.unwrap(),
        Some(OwnerQuota {
            quota: 50,
            other_namespaces: vec![extra],
        })
    );
    assert_eq!(namespace_quota(&store, bobs).await.unwrap(), None);
    let err = namespace_quota(&store, NamespaceId::from_bytes([0; 16]))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

pub async fn a_signed_in_device_brings_its_mounts<S: AccountStore>(store: S) {
    let (code, _) = create_invite(&store, "dora", None, 0).await.unwrap();
    let (request, user, home) = signup_request(&store, &code).await;
    let session = signup(&store, &request, 0).await.unwrap();

    let signed_in = authenticate(&store, &session.device_token, 10)
        .await
        .unwrap();
    assert_eq!(
        (signed_in.user.id, signed_in.device.id),
        (user, session.device_id)
    );
    assert_eq!(signed_in.mounts, vec![home]);
    let err = authenticate(&store, "not a token", 10).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthenticated);
}

pub async fn a_failed_signup_leaves_nothing<S: AccountStore>(store: S) {
    let (code, _) = create_invite(&store, "carol", None, 0).await.unwrap();
    let (request, user, namespace) = signup_request(&store, &code).await;
    // Someone else already has the namespace the invite reserved, so signup fails after
    // writing the user.
    let (someone, _) = user_with_namespace(&store, 1).await;
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_namespace(namespace, someone).await.unwrap();
    tx.commit().await.unwrap();

    assert!(signup(&store, &request, 0).await.is_err());
    let mut read = store.read_accounts().await.unwrap();
    assert_eq!(read.user_by_username("carol").await.unwrap(), None);
    assert!(read.devices(user).await.unwrap().is_empty());
    assert!(read.mounts(user).await.unwrap().is_empty());
    assert_eq!(
        read.namespace_owner(namespace).await.unwrap(),
        Some(someone),
        "only what was there before"
    );
    drop(read);
    invite_info(&store, &code, 0)
        .await
        .expect("the invite is still unused");
}

pub async fn ten_failed_sign_ins_throttle_until_the_window_passes<S: AccountStore>(store: S) {
    let (code, _) = create_invite(&store, "erin", None, 0).await.unwrap();
    let (request, _, _) = signup_request(&store, &code).await;
    signup(&store, &request, 0).await.unwrap();
    let here: IpAddr = "203.0.113.5".parse().unwrap();
    let elsewhere: IpAddr = "198.51.100.1".parse().unwrap();
    let attempt = |username: &str, key: [u8; 32]| LoginRequest {
        username: username.into(),
        password_auth_key: key,
        device_name: "phone".into(),
    };
    let right = attempt("erin", request.password_auth_key);

    for t in 0..10 {
        let err = login(&store, here, &attempt("erin", [0; 32]), t)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthenticated, "attempt {t}");
    }
    let err = login(&store, here, &right, 10).await.unwrap_err();
    assert_eq!(
        (err.code, err.retry_after),
        (ErrorCode::Throttled, Some(890)),
        "this address, even with the right key, until the first failure is 15 minutes old"
    );
    login(&store, elsewhere, &right, 10)
        .await
        .expect("the right key, from elsewhere: failures never lock out the owner");
    let err = login(&store, elsewhere, &attempt("erin", [0; 32]), 10)
        .await
        .unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::Throttled,
        "a wrong key for the username, from anywhere"
    );
    let err = login(&store, here, &attempt("someone", [0; 32]), 10)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Throttled, "anyone, from this address");

    login(&store, here, &right, WINDOW_SECS)
        .await
        .expect("allowed again once the first failure is 15 minutes old");
}

/// A username no account could have is answered as an unknown one, and its failures are
/// kept under the address alone: nothing is ever stored under the name.
pub async fn a_username_no_account_could_have_is_never_stored<S: AccountStore>(store: S) {
    let here: IpAddr = "203.0.113.5".parse().unwrap();
    let long = "x".repeat(64 * 1024);
    let names = [long.as_str(), "Not A Username", ""];
    for (n, username) in names.iter().enumerate() {
        let at = n as i64;
        let attempt = LoginRequest {
            username: (*username).into(),
            password_auth_key: [0; 32],
            device_name: "phone".into(),
        };
        let err = login(&store, here, &attempt, at).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthenticated);
        let bundle = RecoverBundleRequest {
            username: (*username).into(),
            recovery_auth_key: [0; 32],
        };
        let err = recovery_bundle(&store, here, &bundle, at)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthenticated);
    }
    let mut read = store.read_accounts().await.unwrap();
    for username in names {
        let key = format!("user:{username}");
        assert!(
            read.auth_failures(&key, -1).await.unwrap().is_empty(),
            "nothing under {:.20}",
            username
        );
    }
    assert_eq!(
        read.auth_failures("ip:203.0.113.5", -1)
            .await
            .unwrap()
            .len(),
        names.len() * 2,
        "every attempt counts against the address"
    );
}

/// A signed-up account with password "pw": its keys, and its first device.
async fn signed_up<S: AccountStore>(store: &S, username: &str) -> (NewAccount, DeviceSession) {
    let (code, _) = create_invite(store, username, None, 0).await.unwrap();
    let invite = invite_info(store, &code, 0).await.unwrap();
    let keys = create_account(
        invite.user_id,
        invite.namespace_id,
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let request = SignupRequest {
        invite_code: code,
        bundle: keys.bundle.encode(),
        password_auth_key: *keys.password_auth_key.as_bytes(),
        recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
        device_name: "laptop".into(),
    };
    let session = signup(store, &request, 0).await.unwrap();
    (keys, session)
}

fn sign_in(username: &str, key: [u8; 32]) -> LoginRequest {
    LoginRequest {
        username: username.into(),
        password_auth_key: key,
        device_name: "phone".into(),
    }
}

fn here() -> IpAddr {
    IpAddr::from([203, 0, 113, 9])
}

/// Prelogin for an account made with the default parameters looks like prelogin for a
/// name nobody has: the same parameters, a salt of the same length, stable for the name.
pub async fn prelogin_looks_the_same_for_real_and_unknown_users<S: AccountStore>(store: S) {
    let (code, _) = create_invite(&store, "fay", None, 0).await.unwrap();
    let (mut request, _, _) = signup_request(&store, &code).await;
    // The server reads only the parameters a bundle names, so the case names the default
    // ones without spending a derivation at that cost.
    let mut bundle = KeyBundle::decode(&request.bundle).unwrap();
    bundle.password.params = Argon2Params::DEFAULT;
    request.bundle = bundle.encode();
    signup(&store, &request, 0).await.unwrap();

    let secret = [7; 32];
    let real = prelogin(&store, &secret, "fay").await.unwrap();
    let unknown = prelogin(&store, &secret, "gus").await.unwrap();
    let params =
        |p: &klenba_protocol::PreloginResponse| (p.memory_kib, p.iterations, p.parallelism);
    let d = Argon2Params::DEFAULT;
    assert_eq!(params(&real), (d.memory_kib, d.iterations, d.parallelism));
    assert_eq!(params(&unknown), params(&real));
    assert_eq!(real.salt, bundle.password.salt);
    assert_ne!(unknown.salt, real.salt);
    assert_eq!(prelogin(&store, &secret, "gus").await.unwrap(), unknown);
    assert_ne!(
        prelogin(&store, &[8; 32], "gus").await.unwrap().salt,
        unknown.salt,
        "the fake salt is keyed by the server secret"
    );
}

/// A bundle for another user, or without a key for the invite's namespace, is refused, and
/// the invite stays unused.
pub async fn signup_checks_the_bundle_against_the_invite<S: AccountStore>(store: S) {
    let (code, _) = create_invite(&store, "hal", None, 0).await.unwrap();
    let invite = invite_info(&store, &code, 0).await.unwrap();
    let (request, _, _) = signup_request(&store, &code).await;
    for (user, namespace) in [
        (UserId::from_bytes([1; 16]), invite.namespace_id),
        (invite.user_id, NamespaceId::from_bytes([1; 16])),
    ] {
        let other = create_account(user, namespace, "pw", Argon2Params::MINIMUM).unwrap();
        let mismatched = SignupRequest {
            bundle: other.bundle.encode(),
            ..request.clone()
        };
        let err = signup(&store, &mismatched, 0).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Malformed);
    }
    invite_info(&store, &code, 0)
        .await
        .expect("the invite is still unused");
    signup(&store, &request, 0).await.unwrap();
}

/// A password change needs the current password, the current revision, a later
/// generation, and a bundle that changes the password slot alone; then only the new
/// password signs in. A recovery-key change is the same for its slot.
pub async fn password_and_recovery_key_changes<S: AccountStore>(store: S) {
    let (keys, session) = signed_up(&store, "ida").await;
    let user = authenticate(&store, &session.device_token, 0)
        .await
        .unwrap()
        .user;
    let master = keys
        .bundle
        .unlock_with_password(&keys.bundle.password_keys("pw").unwrap())
        .unwrap();
    let current = *keys.password_auth_key.as_bytes();
    let (new_bundle, new_auth) = keys
        .bundle
        .change_password(&master, "new pw", Argon2Params::MINIMUM)
        .unwrap();
    let password = |current: [u8; 32], rev: u64, bundle: &KeyBundle| PasswordChangeRequest {
        current_password_auth_key: current,
        bundle_rev: rev,
        new_bundle: bundle.encode(),
        new_password_auth_key: *new_auth.as_bytes(),
    };
    let (recovery_bundle_only, _, _) = keys.bundle.regenerate_recovery_key(&master).unwrap();
    let stale = KeyBundle {
        generation: keys.bundle.generation,
        ..new_bundle.clone()
    };
    for (request, code) in [
        (
            password([9; 32], 1, &new_bundle),
            ErrorCode::Unauthenticated,
        ),
        (password(current, 7, &new_bundle), ErrorCode::BundleConflict),
        (password(current, 1, &stale), ErrorCode::BundleConflict),
        (
            password(current, 1, &recovery_bundle_only),
            ErrorCode::Malformed,
        ),
    ] {
        let err = change_password(&store, here(), &user, &request, 10)
            .await
            .unwrap_err();
        assert_eq!(err.code, code);
    }
    let updated = change_password(
        &store,
        here(),
        &user,
        &password(current, 1, &new_bundle),
        10,
    )
    .await
    .unwrap();
    assert_eq!(updated.bundle_rev, 2);
    let err = login(&store, here(), &sign_in("ida", current), 11)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthenticated, "the old password");
    login(&store, here(), &sign_in("ida", *new_auth.as_bytes()), 11)
        .await
        .unwrap();

    // The recovery key, from the bundle the password change stored.
    let (with_recovery, newer_recovery, newer_recovery_auth) =
        new_bundle.regenerate_recovery_key(&master).unwrap();
    let recovery = |bundle: &KeyBundle| RecoveryKeyChangeRequest {
        current_password_auth_key: *new_auth.as_bytes(),
        bundle_rev: 2,
        new_bundle: bundle.encode(),
        new_recovery_auth_key: *newer_recovery_auth.as_bytes(),
    };
    let err = change_recovery_key(&store, here(), &user, &recovery(&recovery_bundle_only), 12)
        .await
        .unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::Malformed,
        "it undoes the password change"
    );
    let updated = change_recovery_key(&store, here(), &user, &recovery(&with_recovery), 12)
        .await
        .unwrap();
    assert_eq!(updated.bundle_rev, 3);
    let fetched = recovery_bundle(
        &store,
        here(),
        &RecoverBundleRequest {
            username: "ida".into(),
            recovery_auth_key: *newer_recovery.auth_key().as_bytes(),
        },
        13,
    )
    .await
    .unwrap();
    assert_eq!(fetched.bundle, with_recovery.encode());
    let err = recovery_bundle(
        &store,
        here(),
        &RecoverBundleRequest {
            username: "ida".into(),
            recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
        },
        13,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthenticated, "the old recovery key");
}

/// The recovery key fetches the bundle and sets a new password, keeping the other
/// devices; a wrong key is refused; a disabled user gets 403.
pub async fn recovery_bundle_and_recover<S: AccountStore>(store: S) {
    let (keys, session) = signed_up(&store, "jo").await;
    let key = *keys.recovery_auth_key.as_bytes();
    let fetched = recovery_bundle(
        &store,
        here(),
        &RecoverBundleRequest {
            username: "jo".into(),
            recovery_auth_key: key,
        },
        0,
    )
    .await
    .unwrap();
    assert_eq!(
        (fetched.bundle, fetched.bundle_rev),
        (keys.bundle.encode(), 1)
    );

    let (reset, new_auth) = keys
        .bundle
        .reset_password(&keys.recovery_key, "new pw", Argon2Params::MINIMUM)
        .unwrap();
    let request = |key: [u8; 32], bundle: &KeyBundle| RecoverRequest {
        username: "jo".into(),
        recovery_auth_key: key,
        new_bundle: bundle.encode(),
        new_password_auth_key: *new_auth.as_bytes(),
        device_name: "new laptop".into(),
    };
    let err = recover(&store, here(), &request([0; 32], &reset), 1)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthenticated);
    let master = keys
        .bundle
        .unlock_with_recovery_key(&keys.recovery_key)
        .unwrap();
    let (other_slot, _, _) = keys.bundle.regenerate_recovery_key(&master).unwrap();
    let err = recover(&store, here(), &request(key, &other_slot), 1)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Malformed);

    let recovered = recover(&store, here(), &request(key, &reset), 1)
        .await
        .unwrap();
    authenticate(&store, &recovered.device_token, 2)
        .await
        .expect("the new device");
    authenticate(&store, &session.device_token, 2)
        .await
        .expect("the other devices stay signed in");
    login(&store, here(), &sign_in("jo", *new_auth.as_bytes()), 2)
        .await
        .unwrap();

    crate::admin::set_disabled(&store, "jo", true)
        .await
        .unwrap();
    let err = recovery_bundle(
        &store,
        here(),
        &RecoverBundleRequest {
            username: "jo".into(),
            recovery_auth_key: key,
        },
        3,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
}

/// A revoked device's token stops working at once; a disabled user's devices and sign-ins
/// get 403 until the user is enabled again.
pub async fn revoked_devices_and_disabled_users<S: AccountStore>(store: S) {
    let (keys, laptop) = signed_up(&store, "kim").await;
    let password = *keys.password_auth_key.as_bytes();
    let phone = login(&store, here(), &sign_in("kim", password), 1)
        .await
        .unwrap();
    let user = authenticate(&store, &laptop.device_token, 1)
        .await
        .unwrap()
        .user;

    revoke_device(&store, &user, phone.device_id).await.unwrap();
    let err = authenticate(&store, &phone.device_token, 2)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthenticated);
    let err = revoke_device(&store, &user, phone.device_id)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound, "already revoked");

    crate::admin::set_disabled(&store, "kim", true)
        .await
        .unwrap();
    let err = authenticate(&store, &laptop.device_token, 3)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = login(&store, here(), &sign_in("kim", password), 3)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    let err = crate::admin::set_disabled(&store, "nobody", true)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    crate::admin::set_disabled(&store, "kim", false)
        .await
        .unwrap();
    authenticate(&store, &laptop.device_token, 4)
        .await
        .expect("enabled again");
}

pub async fn deleting_a_user_removes_what_is_theirs<S: AccountStore>(store: S) {
    let (alice, alice_ns) = user_with_namespace(&store, 1).await;
    let (bob, bob_ns) = user_with_namespace(&store, 2).await;
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_device(&device(9, alice, 50)).await.unwrap();
    tx.insert_device(&device(8, bob, 60)).await.unwrap();
    tx.insert_invite(&InviteRow {
        code_hash: [3; 32],
        username: "user1".into(),
        user_id: alice,
        namespace_id: alice_ns,
        created_at: 10,
        expires_at: 20,
        used_at: Some(11),
        quota_bytes: None,
    })
    .await
    .unwrap();
    tx.insert_mount(bob, alice_ns, "/shared").await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.write_accounts().await.unwrap();
    assert!(tx.delete_user(alice).await.unwrap());
    assert!(!tx.delete_user(alice).await.unwrap(), "only once");
    tx.commit().await.unwrap();

    let mut tx = store.read_accounts().await.unwrap();
    assert_eq!(tx.user(alice).await.unwrap(), None);
    assert_eq!(tx.user_by_username("user1").await.unwrap(), None);
    assert!(tx.devices(alice).await.unwrap().is_empty());
    assert_eq!(tx.device_by_token(&[9; 32]).await.unwrap(), None);
    assert_eq!(tx.invite(&[3; 32]).await.unwrap(), None);
    assert_eq!(tx.namespace_owner(alice_ns).await.unwrap(), None);
    assert!(tx.owned_namespaces(alice).await.unwrap().is_empty());
    assert!(tx.mounts(alice).await.unwrap().is_empty());
    assert!(
        !tx.username_reserved("user1", 0).await.unwrap(),
        "the username is free again"
    );
    // Bob keeps what is his, and loses the mount of Alice's namespace.
    assert!(tx.user(bob).await.unwrap().is_some());
    assert_eq!(tx.devices(bob).await.unwrap().len(), 1);
    assert_eq!(tx.owned_namespaces(bob).await.unwrap(), vec![bob_ns]);
    assert_eq!(
        tx.mounts(bob).await.unwrap(),
        vec![(bob_ns, "/".to_owned())]
    );
}

/// A quota cannot be set on a user who does not exist yet, so an invite carries it: the
/// account is created with it, and an invite without one makes an account without one.
pub async fn an_invite_gives_its_user_the_quota<S: AccountStore>(store: S) {
    for (name, quota) in [("quinn", Some(100_000)), ("rhea", None)] {
        let (code, _) = create_invite(&store, name, quota, 0).await.unwrap();
        let (request, user, _) = signup_request(&store, &code).await;
        signup(&store, &request, 0).await.unwrap();

        let mut tx = store.read_accounts().await.unwrap();
        let row = tx.user(user).await.unwrap().unwrap();
        assert_eq!(row.quota_bytes, quota, "{name}");
    }
}
