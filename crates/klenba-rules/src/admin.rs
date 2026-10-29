//! Managing users, as the owner does: invites, the user listing, disabling and quotas.
//! `klenba-server admin` runs these on the home server; the Worker's admin routes run
//! them on the Accounts object.

use klenba_core::{NamespaceId, UserId};
use klenba_protocol::ErrorCode;

use crate::accounts;
use crate::blob::BlobStore;
use crate::error::{ApiError, ApiResult};
use crate::namespace::Namespace;
use crate::notify::LocalNotifier;
use crate::store::{AccountStore, AccountTx, NamespaceStore, UserListing};

/// Reserves a user ID and a namespace for `username`, and returns a one-time invite code
/// and when it expires. Refused for a malformed username, or one that already has an
/// account or a pending invite. The account is created with `quota_bytes` (none:
/// unlimited), which the invite carries because a quota cannot be set on a user that does
/// not exist yet.
pub async fn invite<S: AccountStore>(
    store: &S,
    username: &str,
    quota_bytes: Option<u64>,
    now: i64,
) -> ApiResult<(String, i64)> {
    accounts::create_invite(store, username, quota_bytes, now).await
}

/// Every user, by username, with the namespaces they own. A user's usage is the total of
/// those namespaces, which the caller reads from wherever the namespaces are kept.
pub async fn users<S: AccountStore>(store: &S) -> ApiResult<Vec<(UserListing, Vec<NamespaceId>)>> {
    let mut read = store.read_accounts().await?;
    let mut users = Vec::new();
    for user in read.user_listings().await? {
        let owned = read.owned_namespaces(user.id).await?;
        users.push((user, owned));
    }
    Ok(users)
}

/// Whether `username` cannot be given out at `now`: a user has it, or an invite for it is
/// unused and unexpired. It asks the question that refuses an invite, so the two agree.
pub async fn username_reserved<S: AccountStore>(
    store: &S,
    username: &str,
    now: i64,
) -> ApiResult<bool> {
    let mut read = store.read_accounts().await?;
    Ok(read.username_reserved(username, now).await?)
}

fn no_such_user(username: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, format!("no user named `{username}`"))
}

/// Blocks, or lifts the block on, every sign-in and request of `username`.
pub async fn set_disabled<S: AccountStore>(
    store: &S,
    username: &str,
    disabled: bool,
) -> ApiResult<()> {
    let mut tx = store.write_accounts().await?;
    if !tx.set_disabled(username, disabled).await? {
        return Err(no_such_user(username));
    }
    tx.commit().await?;
    Ok(())
}

/// Sets `username`'s storage quota in bytes; None for unlimited.
pub async fn set_quota<S: AccountStore>(
    store: &S,
    username: &str,
    quota_bytes: Option<u64>,
) -> ApiResult<()> {
    let mut tx = store.write_accounts().await?;
    if !tx.set_quota(username, quota_bytes).await? {
        return Err(no_such_user(username));
    }
    tx.commit().await?;
    Ok(())
}

/// The user `username` names, once the checks for deleting them pass: they exist and are
/// disabled, so that a mistyped name cannot remove a working account. Returns their
/// ID and the namespaces they own, to purge before their records go.
pub async fn deletable<S: AccountStore>(
    store: &S,
    username: &str,
) -> ApiResult<(UserId, Vec<NamespaceId>)> {
    let mut tx = store.read_accounts().await?;
    let user = tx
        .user_by_username(username)
        .await?
        .ok_or_else(|| no_such_user(username))?;
    if !user.disabled {
        return Err(ApiError::malformed(format!(
            "`{username}` is not disabled: disable the user before deleting them"
        )));
    }
    Ok((user.id, tx.owned_namespaces(user.id).await?))
}

/// Deletes the user's records: their devices, invites, mounts, the namespaces they own
/// and the user. Checks again that they exist and are disabled. Their namespaces' contents
/// are purged first, with [`Namespace::purge`](crate::namespace::Namespace::purge).
pub async fn delete_records<S: AccountStore>(store: &S, username: &str) -> ApiResult<()> {
    let (user, _) = deletable(store, username).await?;
    let mut tx = store.write_accounts().await?;
    if !tx.delete_user(user).await? {
        return Err(no_such_user(username));
    }
    tx.commit().await?;
    Ok(())
}

/// Deletes a disabled user and the data of the namespaces they own: chunk bytes, then
/// each namespace's records, then the user's. A failure part-way leaves the user
/// disabled and in place, and the call can be made again. Chunk bytes written by an
/// upload that was in flight when the user was disabled may stay in the bucket.
pub async fn delete_user<A, N, B>(
    accounts: &A,
    namespaces: &N,
    blobs: &B,
    username: &str,
) -> ApiResult<()>
where
    A: AccountStore,
    N: NamespaceStore + Clone,
    B: BlobStore + Clone,
{
    let (_, owned) = deletable(accounts, username).await?;
    for id in owned {
        Namespace::new(
            namespaces.clone(),
            blobs.clone(),
            LocalNotifier::default(),
            id,
        )
        .purge()
        .await?;
    }
    delete_records(accounts, username).await
}
