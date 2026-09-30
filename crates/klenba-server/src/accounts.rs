//! Invites, signup, login, recovery, password and recovery-key changes, and devices.
//!
//! The server only ever holds SHA-256 hashes of auth keys, device tokens and invite
//! codes, and compares them in constant time.

use std::net::IpAddr;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use klenba_core::keys::{Argon2Params, KeyBundle};
use klenba_core::{NamespaceId, UserId};
use klenba_protocol::*;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{ApiError, ApiResult};
use crate::store::{AccountStore, AccountTx, DeviceRow, InviteRow, UserRow};
use crate::throttle::Throttle;

/// How long an invite can be used.
pub const INVITE_TTL_SECS: i64 = 7 * 24 * 60 * 60;
/// `last_seen_at` is updated at most this often per device.
pub const TOUCH_INTERVAL_SECS: i64 = 60;
const MAX_DEVICE_NAME_CHARS: usize = 100;

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn matches(stored_hash: &[u8; 32], secret: &[u8]) -> bool {
    bool::from(sha256(secret).ct_eq(stored_hash))
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("operating system random number generator failed");
    bytes
}

/// Usernames: 1 to 64 of `a-z`, `0-9`, `.`, `-`, `_`.
pub fn validate_username(username: &str) -> Result<(), String> {
    let ok = (1..=64).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err("usernames are 1 to 64 characters: lowercase letters, digits, `.`, `-` and `_`".into())
    }
}

fn validate_device_name(name: &str) -> ApiResult<()> {
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_DEVICE_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(ApiError::malformed(format!(
            "device names are 1 to {MAX_DEVICE_NAME_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

fn decode_bundle(bytes: &[u8]) -> ApiResult<KeyBundle> {
    KeyBundle::decode(bytes).map_err(|e| ApiError::malformed(format!("key bundle: {e}")))
}

fn check_params(bundle: &KeyBundle) -> ApiResult<()> {
    bundle
        .password
        .params
        .check()
        .map_err(|e| ApiError::malformed(format!("key bundle: {e}")))
}

/// A new device for `user`: its row and the token to hand to the client.
fn new_device(user: UserId, name: &str, now: i64) -> (DeviceRow, DeviceSession) {
    let token = URL_SAFE_NO_PAD.encode(random::<32>());
    let row = DeviceRow {
        id: DeviceId::from_bytes(random()),
        user_id: user,
        name: name.to_owned(),
        token_hash: sha256(token.as_bytes()),
        created_at: now,
        last_seen_at: now,
    };
    let session = DeviceSession {
        device_id: row.id,
        device_token: token,
    };
    (row, session)
}

// ---- Invites -------------------------------------------------------------------------

/// Reserves a user ID and namespace ID for `username` and returns the one-time code.
pub async fn create_invite<S: AccountStore>(
    store: &S,
    username: &str,
    now: i64,
) -> ApiResult<(String, i64)> {
    validate_username(username).map_err(ApiError::malformed)?;
    let code: String = random::<16>().iter().map(|b| format!("{b:02x}")).collect();
    let expires_at = now + INVITE_TTL_SECS;
    let mut tx = store.write_accounts().await?;
    if tx.username_reserved(username, now).await? {
        return Err(ApiError::malformed(format!(
            "`{username}` already has an account or a pending invite"
        )));
    }
    tx.insert_invite(&InviteRow {
        code_hash: sha256(code.as_bytes()),
        username: username.to_owned(),
        user_id: UserId::random(),
        namespace_id: NamespaceId::random(),
        created_at: now,
        expires_at,
        used_at: None,
    })
    .await?;
    tx.commit().await?;
    Ok((code, expires_at))
}

/// A usable invite: exists, unused, unexpired. Anything else is simply not found.
async fn usable_invite<T: AccountTx>(tx: &mut T, code: &str, now: i64) -> ApiResult<InviteRow> {
    match tx.invite(&sha256(code.as_bytes())).await? {
        Some(invite) if invite.used_at.is_none() && invite.expires_at > now => Ok(invite),
        _ => Err(ApiError::not_found()),
    }
}

pub async fn invite_info<S: AccountStore>(
    store: &S,
    code: &str,
    now: i64,
) -> ApiResult<InviteInfo> {
    let invite = usable_invite(&mut store.read_accounts().await?, code, now).await?;
    Ok(InviteInfo {
        username: invite.username,
        user_id: invite.user_id,
        namespace_id: invite.namespace_id,
    })
}

// ---- Signup, prelogin, login ---------------------------------------------------------

pub async fn signup<S: AccountStore>(
    store: &S,
    request: &SignupRequest,
    now: i64,
) -> ApiResult<DeviceSession> {
    validate_device_name(&request.device_name)?;
    let mut tx = store.write_accounts().await?;
    let invite = usable_invite(&mut tx, &request.invite_code, now).await?;
    let bundle = decode_bundle(&request.bundle)?;
    if bundle.user_id != invite.user_id {
        return Err(ApiError::malformed(
            "key bundle is for a different user than the invite",
        ));
    }
    if !bundle
        .namespace_keys
        .iter()
        .any(|k| k.namespace_id == invite.namespace_id)
    {
        return Err(ApiError::malformed(
            "key bundle has no key for the invite's namespace",
        ));
    }
    check_params(&bundle)?;
    if tx.user_by_username(&invite.username).await?.is_some() {
        return Err(ApiError::not_found());
    }

    tx.insert_user(&UserRow {
        id: invite.user_id,
        username: invite.username.clone(),
        disabled: false,
        quota_bytes: None,
        created_at: now,
        password_verifier: sha256(&request.password_auth_key),
        recovery_verifier: sha256(&request.recovery_auth_key),
        bundle: request.bundle.clone(),
        bundle_rev: 1,
    })
    .await?;
    tx.insert_namespace(invite.namespace_id, invite.user_id)
        .await?;
    tx.insert_mount(invite.user_id, invite.namespace_id, "/")
        .await?;
    let (device, session) = new_device(invite.user_id, &request.device_name, now);
    tx.insert_device(&device).await?;
    tx.mark_invite_used(&invite.code_hash, now).await?;
    tx.commit().await?;
    Ok(session)
}

/// For unknown usernames: a salt that is stable per username and reveals nothing.
fn fake_salt(secret: &[u8; 32], username: &str) -> [u8; 16] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("any key length works");
    mac.update(b"klenba prelogin salt\0");
    mac.update(username.as_bytes());
    let out = mac.finalize().into_bytes();
    out[..16].try_into().expect("HMAC-SHA256 is 32 bytes")
}

pub async fn prelogin<S: AccountStore>(
    store: &S,
    secret: &[u8; 32],
    username: &str,
) -> ApiResult<PreloginResponse> {
    let user = store
        .read_accounts()
        .await?
        .user_by_username(username)
        .await?;
    let (salt, params) = match user {
        Some(user) => {
            let bundle = KeyBundle::decode(&user.bundle).map_err(|e| {
                tracing::error!("stored bundle for {username} does not decode: {e}");
                ApiError::internal()
            })?;
            (bundle.password.salt, bundle.password.params)
        }
        None => (fake_salt(secret, username), Argon2Params::DEFAULT),
    };
    Ok(PreloginResponse {
        salt,
        memory_kib: params.memory_kib,
        iterations: params.iterations,
        parallelism: params.parallelism,
    })
}

fn throttle_check(throttle: &Throttle, username: &str, ip: IpAddr, now: i64) -> ApiResult<()> {
    throttle
        .check(Some(username), ip, now)
        .map_err(ApiError::throttled)
}

pub async fn login<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    request: &LoginRequest,
    now: i64,
) -> ApiResult<LoginResponse> {
    throttle_check(throttle, &request.username, ip, now)?;
    validate_device_name(&request.device_name)?;
    let mut tx = store.write_accounts().await?;
    let user = tx.user_by_username(&request.username).await?;
    let verified = match &user {
        Some(u) => matches(&u.password_verifier, &request.password_auth_key),
        None => {
            // Same work as a real check, so timing does not reveal which usernames exist.
            let _ = matches(&[0; 32], &request.password_auth_key);
            false
        }
    };
    let Some(user) = user.filter(|_| verified) else {
        throttle.record_failure(Some(&request.username), ip, now);
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "wrong username or password",
        ));
    };
    if user.disabled {
        return Err(ApiError::forbidden("this account is disabled"));
    }
    let (device, session) = new_device(user.id, &request.device_name, now);
    tx.insert_device(&device).await?;
    tx.commit().await?;
    Ok(LoginResponse {
        device_id: session.device_id,
        device_token: session.device_token,
        bundle: user.bundle,
        bundle_rev: user.bundle_rev,
    })
}

// ---- Authenticated requests ---------------------------------------------------------

/// A device signed in by its token.
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub user: UserRow,
    pub device: DeviceRow,
    /// The namespaces mounted for the user: the only ones the device may use.
    pub mounts: Vec<NamespaceId>,
}

/// Checks a device token. 401 for missing, unknown or revoked tokens; 403 for disabled users.
pub async fn authenticate<S: AccountStore>(
    store: &S,
    token: &str,
    now: i64,
) -> ApiResult<SignedIn> {
    let hash = sha256(token.as_bytes());
    let mut read = store.read_accounts().await?;
    let device = read
        .device_by_token(&hash)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    let user = read
        .user(device.user_id)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    let mounts = read
        .mounts(user.id)
        .await?
        .into_iter()
        .map(|(ns, _)| ns)
        .collect();
    drop(read);
    if user.disabled {
        return Err(ApiError::forbidden("this account is disabled"));
    }
    if now - device.last_seen_at >= TOUCH_INTERVAL_SECS {
        let mut tx = store.write_accounts().await?;
        tx.touch_device(device.id, now).await?;
        tx.commit().await?;
    }
    Ok(SignedIn {
        user,
        device,
        mounts,
    })
}

/// The account as its devices see it, with `usage_bytes` as the namespaces it owns report.
pub async fn account<S: AccountStore>(
    store: &S,
    user: &UserRow,
    usage_bytes: u64,
) -> ApiResult<AccountResponse> {
    let mut read = store.read_accounts().await?;
    let mounts = read
        .mounts(user.id)
        .await?
        .into_iter()
        .map(|(namespace_id, path)| Mount { namespace_id, path })
        .collect();
    Ok(AccountResponse {
        username: user.username.clone(),
        user_id: user.id,
        bundle: user.bundle.clone(),
        bundle_rev: user.bundle_rev,
        usage_bytes,
        quota_bytes: user.quota_bytes,
        mounts,
    })
}

// ---- Namespaces ----------------------------------------------------------------------

/// The quota an upload to a namespace counts against, and where else it is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerQuota {
    pub quota: u64,
    /// The owner's other namespaces, whose usage counts against the same quota.
    pub other_namespaces: Vec<NamespaceId>,
}

/// The quota of `namespace`'s owner, or none when the owner has no quota. 404 for a
/// namespace nobody owns.
pub async fn namespace_quota<S: AccountStore>(
    store: &S,
    namespace: NamespaceId,
) -> ApiResult<Option<OwnerQuota>> {
    let mut read = store.read_accounts().await?;
    let owner = read
        .namespace_owner(namespace)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let Some(quota) = read.user(owner).await?.and_then(|u| u.quota_bytes) else {
        return Ok(None);
    };
    let other_namespaces = read
        .owned_namespaces(owner)
        .await?
        .into_iter()
        .filter(|ns| *ns != namespace)
        .collect();
    Ok(Some(OwnerQuota {
        quota,
        other_namespaces,
    }))
}

/// The namespaces `user` owns.
pub async fn owned_namespaces<S: AccountStore>(
    store: &S,
    user: UserId,
) -> ApiResult<Vec<NamespaceId>> {
    Ok(store.read_accounts().await?.owned_namespaces(user).await?)
}

/// Every namespace there is.
pub async fn namespaces<S: AccountStore>(store: &S) -> ApiResult<Vec<NamespaceId>> {
    Ok(store.read_accounts().await?.namespaces().await?)
}

// ---- Devices -------------------------------------------------------------------------

pub async fn devices<S: AccountStore>(
    store: &S,
    user: &UserRow,
    current: DeviceId,
) -> ApiResult<DevicesResponse> {
    let rows = store.read_accounts().await?.devices(user.id).await?;
    Ok(DevicesResponse {
        devices: rows
            .into_iter()
            .map(|d| DeviceInfo {
                device_id: d.id,
                current: d.id == current,
                name: d.name,
                created_at: d.created_at,
                last_seen_at: d.last_seen_at,
            })
            .collect(),
    })
}

pub async fn revoke_device<S: AccountStore>(
    store: &S,
    user: &UserRow,
    device: DeviceId,
) -> ApiResult<()> {
    let mut tx = store.write_accounts().await?;
    if !tx.delete_device(user.id, device).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(())
}

// ---- Bundle changes -----------------------------------------------------------------

fn only_password_changed(old: &KeyBundle, new: &KeyBundle) -> bool {
    old.user_id == new.user_id
        && old.master_key_id == new.master_key_id
        && old.recovery == new.recovery
        && old.namespace_keys == new.namespace_keys
        && old.keypair == new.keypair
}

fn only_recovery_changed(old: &KeyBundle, new: &KeyBundle) -> bool {
    old.user_id == new.user_id
        && old.master_key_id == new.master_key_id
        && old.password == new.password
        && old.namespace_keys == new.namespace_keys
        && old.keypair == new.keypair
}

/// Which slot a bundle change may touch.
enum Slot {
    Password,
    Recovery,
}

/// Shared by password and recovery-key changes: re-check the current password, the
/// expected revision and the shape of the change, then store it.
#[allow(clippy::too_many_arguments)]
async fn change_slot<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    user: &UserRow,
    current_password_auth_key: &[u8; 32],
    bundle_rev: u64,
    new_bundle: &[u8],
    new_auth_key: &[u8; 32],
    slot: Slot,
    now: i64,
) -> ApiResult<BundleUpdated> {
    throttle_check(throttle, &user.username, ip, now)?;
    let mut tx = store.write_accounts().await?;
    let stored = tx
        .user(user.id)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    if !matches(&stored.password_verifier, current_password_auth_key) {
        throttle.record_failure(Some(&stored.username), ip, now);
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "the current password is wrong",
        ));
    }
    if bundle_rev != stored.bundle_rev {
        return Err(ApiError::new(
            ErrorCode::BundleConflict,
            format!(
                "the key bundle is at revision {}, not {bundle_rev}",
                stored.bundle_rev
            ),
        ));
    }
    let old = decode_bundle(&stored.bundle)?;
    let new = decode_bundle(new_bundle)?;
    let (allowed, what) = match slot {
        Slot::Password => (only_password_changed(&old, &new), "password"),
        Slot::Recovery => (only_recovery_changed(&old, &new), "recovery"),
    };
    if !allowed {
        return Err(ApiError::malformed(format!(
            "the new key bundle may only change the {what} slot"
        )));
    }
    check_params(&new)?;
    let new_rev = stored.bundle_rev + 1;
    let verifier = sha256(new_auth_key);
    let (password_verifier, recovery_verifier) = match slot {
        Slot::Password => (Some(verifier), None),
        Slot::Recovery => (None, Some(verifier)),
    };
    tx.update_bundle(
        user.id,
        new_bundle,
        new_rev,
        password_verifier,
        recovery_verifier,
    )
    .await?;
    tx.commit().await?;
    Ok(BundleUpdated {
        bundle_rev: new_rev,
    })
}

pub async fn change_password<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    user: &UserRow,
    request: &PasswordChangeRequest,
    now: i64,
) -> ApiResult<BundleUpdated> {
    change_slot(
        store,
        throttle,
        ip,
        user,
        &request.current_password_auth_key,
        request.bundle_rev,
        &request.new_bundle,
        &request.new_password_auth_key,
        Slot::Password,
        now,
    )
    .await
}

pub async fn change_recovery_key<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    user: &UserRow,
    request: &RecoveryKeyChangeRequest,
    now: i64,
) -> ApiResult<BundleUpdated> {
    change_slot(
        store,
        throttle,
        ip,
        user,
        &request.current_password_auth_key,
        request.bundle_rev,
        &request.new_bundle,
        &request.new_recovery_auth_key,
        Slot::Recovery,
        now,
    )
    .await
}

/// The user whose recovery auth key this is. Unknown usernames and wrong keys fail the
/// same way, count as failed attempts, and take the same time. Disabled users get 403.
async fn verify_recovery_key<T: AccountTx>(
    tx: &mut T,
    throttle: &Throttle,
    ip: IpAddr,
    username: &str,
    recovery_auth_key: &[u8; 32],
    now: i64,
) -> ApiResult<UserRow> {
    let user = tx.user_by_username(username).await?;
    let verified = match &user {
        Some(u) => matches(&u.recovery_verifier, recovery_auth_key),
        None => {
            let _ = matches(&[0; 32], recovery_auth_key);
            false
        }
    };
    let Some(user) = user.filter(|_| verified) else {
        throttle.record_failure(Some(username), ip, now);
        return Err(ApiError::new(
            ErrorCode::Unauthenticated,
            "wrong username or recovery key",
        ));
    };
    if user.disabled {
        return Err(ApiError::forbidden("this account is disabled"));
    }
    Ok(user)
}

/// The key bundle, for a device recovering an account: it has neither the password nor
/// the bundle, only the recovery key.
pub async fn recovery_bundle<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    request: &RecoverBundleRequest,
    now: i64,
) -> ApiResult<RecoverBundleResponse> {
    throttle_check(throttle, &request.username, ip, now)?;
    let mut tx = store.read_accounts().await?;
    let user = verify_recovery_key(
        &mut tx,
        throttle,
        ip,
        &request.username,
        &request.recovery_auth_key,
        now,
    )
    .await?;
    Ok(RecoverBundleResponse {
        bundle: user.bundle,
        bundle_rev: user.bundle_rev,
    })
}

pub async fn recover<S: AccountStore>(
    store: &S,
    throttle: &Throttle,
    ip: IpAddr,
    request: &RecoverRequest,
    now: i64,
) -> ApiResult<DeviceSession> {
    throttle_check(throttle, &request.username, ip, now)?;
    validate_device_name(&request.device_name)?;
    let mut tx = store.write_accounts().await?;
    let user = verify_recovery_key(
        &mut tx,
        throttle,
        ip,
        &request.username,
        &request.recovery_auth_key,
        now,
    )
    .await?;
    let old = decode_bundle(&user.bundle)?;
    let new = decode_bundle(&request.new_bundle)?;
    if !only_password_changed(&old, &new) {
        return Err(ApiError::malformed(
            "the new key bundle may only change the password slot",
        ));
    }
    check_params(&new)?;
    tx.update_bundle(
        user.id,
        &request.new_bundle,
        user.bundle_rev + 1,
        Some(sha256(&request.new_password_auth_key)),
        None,
    )
    .await?;
    let (device, session) = new_device(user.id, &request.device_name, now);
    tx.insert_device(&device).await?;
    tx.commit().await?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use klenba_core::keys::create_account;

    use super::*;
    use crate::store::conformance::user_with_namespace;
    use crate::store::sqlite::tests::temp_store;

    #[tokio::test]
    async fn namespaces_and_their_owners_quota() {
        let (store, _dir) = temp_store().await;
        let (alice, home) = user_with_namespace(&store, 1).await;
        let (_, bobs) = user_with_namespace(&store, 2).await;
        let extra = NamespaceId::from_bytes([50; 16]);
        let mut tx = store.write_accounts().await.unwrap();
        tx.insert_namespace(extra, alice).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut all = namespaces(&store).await.unwrap();
        all.sort();
        let mut expected = vec![home, bobs, extra];
        expected.sort();
        assert_eq!(all, expected);
        let mut owned = vec![home, extra];
        owned.sort();
        assert_eq!(owned_namespaces(&store, alice).await.unwrap(), owned);

        assert_eq!(namespace_quota(&store, home).await.unwrap(), None);
        crate::admin::set_quota(&store, "user1", Some(50))
            .await
            .unwrap();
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

    #[tokio::test]
    async fn a_signed_in_device_brings_its_mounts() {
        let (store, _dir) = temp_store().await;
        let (alice, home) = user_with_namespace(&store, 1).await;
        let (device, session) = new_device(alice, "laptop", 0);
        let mut tx = store.write_accounts().await.unwrap();
        tx.insert_device(&device).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let signed_in = authenticate(&store, &session.device_token, 10)
            .await
            .unwrap();
        assert_eq!((signed_in.user.id, signed_in.device.id), (alice, device.id));
        assert_eq!(signed_in.mounts, vec![home]);
        let err = authenticate(&store, "not a token", 10).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthenticated);
    }

    #[tokio::test]
    async fn a_failed_signup_leaves_nothing() {
        let (store, _dir) = temp_store().await;
        let (code, _) = create_invite(&store, "carol", 0).await.unwrap();
        let invite = invite_info(&store, &code, 0).await.unwrap();
        let keys = create_account(
            invite.user_id,
            invite.namespace_id,
            "pw",
            Argon2Params::MINIMUM,
        )
        .unwrap();
        let request = SignupRequest {
            invite_code: code.clone(),
            bundle: keys.bundle.encode(),
            password_auth_key: *keys.password_auth_key.as_bytes(),
            recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
            device_name: "laptop".into(),
        };
        // Someone else already has the namespace the invite reserved, so signup fails
        // after writing the user.
        let (someone, _) = user_with_namespace(&store, 1).await;
        let mut tx = store.write_accounts().await.unwrap();
        tx.insert_namespace(invite.namespace_id, someone)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        assert!(signup(&store, &request, 0).await.is_err());
        let mut read = store.read_accounts().await.unwrap();
        assert_eq!(read.user_by_username("carol").await.unwrap(), None);
        assert!(read.devices(invite.user_id).await.unwrap().is_empty());
        assert!(read.mounts(invite.user_id).await.unwrap().is_empty());
        assert_eq!(
            read.namespace_owner(invite.namespace_id).await.unwrap(),
            Some(someone),
            "only what was there before"
        );
        drop(read);
        invite_info(&store, &code, 0)
            .await
            .expect("the invite is still unused");
    }

    #[test]
    fn usernames() {
        for ok in ["bob", "a", "jane.doe", "x_y-z", "user42", &"a".repeat(64)] {
            assert!(validate_username(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Bob", "bob smith", "bøb", "a/b", &"a".repeat(65)] {
            assert!(validate_username(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fake_salts_are_stable_and_distinct() {
        let secret = [7; 32];
        assert_eq!(fake_salt(&secret, "ghost"), fake_salt(&secret, "ghost"));
        assert_ne!(fake_salt(&secret, "ghost"), fake_salt(&secret, "spectre"));
        assert_ne!(fake_salt(&secret, "ghost"), fake_salt(&[8; 32], "ghost"));
    }

    #[test]
    fn device_tokens_are_stored_hashed() {
        let (row, session) = new_device(UserId::random(), "laptop", 0);
        assert_eq!(row.token_hash, sha256(session.device_token.as_bytes()));
        assert_ne!(&row.token_hash[..], session.device_token.as_bytes());
        assert!(matches(&row.token_hash, session.device_token.as_bytes()));
    }
}
