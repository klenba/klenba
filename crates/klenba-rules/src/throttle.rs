//! Throttling of failed authentication attempts, per username and per client IP.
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
    let mut keys = vec![format!("ip:{ip}")];
    keys.extend(username.map(|u| format!("user:{u}")));
    keys
}

/// 429, with how long to wait, when the username or the IP must wait before trying again.
pub async fn check<T: AccountTx>(
    tx: &mut T,
    username: Option<&str>,
    ip: IpAddr,
    now: i64,
) -> ApiResult<()> {
    let mut wait = 0;
    for key in keys(username, ip) {
        let times = tx.auth_failures(&key, now - WINDOW_SECS).await?;
        if let Some(oldest) = times.len().checked_sub(MAX_FAILURES).map(|i| times[i]) {
            wait = wait.max(oldest + WINDOW_SECS - now);
        }
    }
    if wait > 0 {
        Err(ApiError::throttled(wait as u64))
    } else {
        Ok(())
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
