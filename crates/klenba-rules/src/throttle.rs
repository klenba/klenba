//! Throttling of failed authentication attempts, per client IP and per username.
//!
//! An IP that has failed too often is refused before its key is looked at. A username that
//! has failed too often is refused only wrong keys: the right key still signs in, so
//! failures from elsewhere cannot lock out its owner. What the username's limit gave up is
//! little, as a password must already resist far more guesses than an attacker with many
//! addresses could make here, each one an Argon2 derivation on their side.
//!
//! The attempts are kept in the accounts store, inside the sign-in's own write
//! transaction: restarting the server, or unloading the object that holds the accounts,
//! does not reset them, and concurrent attempts are counted one after another.

use std::net::IpAddr;

use crate::error::{ApiError, ApiResult};
use crate::store::AccountTx;

/// Failures that trigger throttling...
pub const MAX_FAILURES: usize = 10;
/// ...within this many seconds.
pub const WINDOW_SECS: i64 = 15 * 60;

/// The IP's key, and the username's when there is one: None for a name no account could
/// have, which is never stored.
fn keys(username: Option<&str>, ip: IpAddr) -> Vec<String> {
    let mut keys = vec![address_key(ip)];
    keys.extend(username.map(username_key));
    keys
}

fn address_key(ip: IpAddr) -> String {
    format!("ip:{ip}")
}

fn username_key(username: &str) -> String {
    format!("user:{username}")
}

/// 429, with how long to wait, when `key` has failed too often within the window.
async fn check_key<T: AccountTx>(tx: &mut T, key: &str, now: i64) -> ApiResult<()> {
    let times = tx.auth_failures(key, now - WINDOW_SECS).await?;
    match times.len().checked_sub(MAX_FAILURES).map(|i| times[i]) {
        Some(oldest) if oldest + WINDOW_SECS > now => {
            Err(ApiError::throttled((oldest + WINDOW_SECS - now) as u64))
        }
        _ => Ok(()),
    }
}

/// 429 when the IP must wait before trying again: checked before any key is, so an address
/// that keeps failing is refused even the right key.
pub async fn check_address<T: AccountTx>(tx: &mut T, ip: IpAddr, now: i64) -> ApiResult<()> {
    check_key(tx, &address_key(ip), now).await
}

/// 429 when the username has failed too often: checked only once a key was wrong, so
/// failures from anywhere else never lock out the account's owner, who has the right key.
/// A username nothing could have is never throttled, as it is never stored.
pub async fn check_username<T: AccountTx>(
    tx: &mut T,
    username: Option<&str>,
    now: i64,
) -> ApiResult<()> {
    match username {
        Some(username) => check_key(tx, &username_key(username), now).await,
        None => Ok(()),
    }
}

/// Records a failed attempt against the username and the IP, and forgets the attempts too
/// old to count. The caller commits, then answers with its error.
pub async fn record_failure<T: AccountTx>(
    tx: &mut T,
    username: Option<&str>,
    ip: IpAddr,
    now: i64,
) -> ApiResult<()> {
    tx.forget_auth_failures(now - WINDOW_SECS).await?;
    for key in keys(username, ip) {
        tx.record_auth_failure(&key, now).await?;
    }
    Ok(())
}
