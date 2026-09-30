//! Waiting for changes across the namespaces a device follows. Each namespace waits on
//! its own; the first to see a commit answers the request, along with any others that
//! changed meanwhile.

use std::collections::BTreeMap;
use std::time::Duration;

use klenba_core::NamespaceId;
use klenba_protocol::limits::{WAIT_DEFAULT_SECS, WAIT_MAX_SECS};
use tokio::task::JoinSet;

use crate::error::{ApiError, ApiResult};
use crate::http::AppState;

/// Returns the namespaces past their cursor: at once if any already are, otherwise as
/// soon as a commit advances one, or none when the timeout passes. The caller has checked
/// that every namespace is mounted for the user.
pub async fn wait(
    state: &AppState,
    cursors: &BTreeMap<NamespaceId, u64>,
    timeout_s: Option<u64>,
) -> ApiResult<Vec<NamespaceId>> {
    if cursors.is_empty() {
        return Err(ApiError::malformed("give at least one namespace cursor"));
    }
    let timeout = Duration::from_secs(timeout_s.unwrap_or(WAIT_DEFAULT_SECS).min(WAIT_MAX_SECS));
    let changed = past_their_cursors(state, cursors).await?;
    if !changed.is_empty() {
        return Ok(changed);
    }

    let mut waiting = JoinSet::new();
    for (&ns, &cursor) in cursors {
        let namespace = state.namespace(ns);
        waiting.spawn(async move { namespace.wait(cursor, timeout).await });
    }
    while let Some(waited) = waiting.join_next().await {
        let passed = waited.map_err(|e| {
            tracing::error!("waiting on a namespace stopped: {e}");
            ApiError::internal()
        })??;
        if passed {
            waiting.abort_all();
            // With any others that changed at the same moment.
            return past_their_cursors(state, cursors).await;
        }
    }
    Ok(Vec::new())
}

/// Those of the namespaces whose sequence value is past their cursor, in order.
async fn past_their_cursors(
    state: &AppState,
    cursors: &BTreeMap<NamespaceId, u64>,
) -> ApiResult<Vec<NamespaceId>> {
    let mut past = Vec::new();
    for (&ns, &cursor) in cursors {
        if state.namespace(ns).seq().await? > cursor {
            past.push(ns);
        }
    }
    Ok(past)
}
