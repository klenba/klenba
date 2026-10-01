//! Managing users, as the owner does: invites, the user listing, disabling and quotas.
//! `klenba-server admin` runs these on the home server; the Worker's admin routes run
//! them on the Accounts object.

use klenba_core::NamespaceId;
use klenba_protocol::ErrorCode;

use crate::accounts;
use crate::error::{ApiError, ApiResult};
use crate::store::{AccountStore, AccountTx, UserListing};

/// Reserves a user ID and a namespace for `username`, and returns a one-time invite code
/// and when it expires. Refused for a malformed username, or one that already has an
/// account or a pending invite.
pub async fn invite<S: AccountStore>(
    store: &S,
    username: &str,
    now: i64,
) -> ApiResult<(String, i64)> {
    accounts::create_invite(store, username, now).await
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
