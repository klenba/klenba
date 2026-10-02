//! Waiting for changes across the namespaces a device follows. Each namespace waits on
//! its own; the first to see a commit answers the request, along with any others that
//! changed meanwhile.

use std::collections::BTreeMap;
use std::time::Duration;

use klenba_core::NamespaceId;
use klenba_protocol::limits::{WAIT_DEFAULT_SECS, WAIT_MAX_SECS};
use tokio::task::JoinSet;

use crate::blob::BlobStore;
use crate::error::{ApiError, ApiResult};
use crate::http::AppState;
use crate::namespace::Namespace;
use crate::notify::Notifier;
use crate::store::NamespaceStore;

/// Returns the namespaces past their cursor: at once if any already are, otherwise as
/// soon as a commit advances one, or none when the timeout passes or the server stops.
/// The caller has checked that every namespace is mounted for the user.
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
        waiting.spawn(async move { wait_for_commit(&namespace, cursor, timeout).await });
    }
    let mut stopping = state.stopping.subscribe();
    loop {
        let waited = tokio::select! {
            waited = waiting.join_next() => waited,
            // Stopping: nothing changed, as when the timeout passes.
            _ = stopping.wait_for(|stopping| *stopping) => None,
        };
        let Some(waited) = waited else {
            waiting.abort_all();
            return Ok(Vec::new());
        };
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

/// Waits until a commit takes `namespace`'s sequence value past `cursor`, for at most
/// `timeout`. True when it has, at once if it already had; false when the time ran out.
pub async fn wait_for_commit<S: NamespaceStore, B: BlobStore, N: Notifier>(
    namespace: &Namespace<S, B, N>,
    cursor: u64,
    timeout: Duration,
) -> ApiResult<bool> {
    // Subscribe before reading, so a commit in between is not missed.
    let mut commits = namespace.subscribe();
    if namespace.seq().await? > cursor {
        return Ok(true);
    }
    let passed = tokio::time::timeout(timeout, commits.wait_for(|seq| *seq > cursor)).await;
    Ok(matches!(passed, Ok(Ok(_))))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use klenba_core::metadata::EntryKind;
    use klenba_core::{EntryId, NameTag};
    use klenba_protocol::{DeviceId, Op, OpResult};
    use klenba_rules::conformance::{MemoryBlobs, user_with_namespace};

    use super::*;
    use crate::notify::LocalNotifier;
    use crate::store::sqlite::tests::temp_store;

    fn folder(n: u8) -> Op {
        Op::Create {
            entry_id: EntryId::from_bytes([n; 16]),
            parent_id: EntryId::ROOT,
            kind: EntryKind::Dir,
            name_tag: NameTag::from_bytes([n; 32]),
            encrypted_metadata: vec![n],
            chunks: vec![],
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn waiting_for_a_commit() {
        let (store, _dir) = temp_store().await;
        let (_, id) = user_with_namespace(&store, 1).await;
        let notifier = LocalNotifier::default();
        let namespace = Namespace::new(store, MemoryBlobs::default(), notifier.clone(), id);
        let commit = |n: u8| {
            let namespace = namespace.clone();
            async move {
                let results = namespace
                    .commit(DeviceId::from_bytes([0xdd; 16]), &[folder(n)], 1000)
                    .await
                    .unwrap();
                assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
            }
        };
        let long = Duration::from_secs(30);
        let prompt = Duration::from_secs(5);

        // Already past the cursor: at once.
        commit(1).await;
        let started = Instant::now();
        assert!(wait_for_commit(&namespace, 0, long).await.unwrap());
        assert!(started.elapsed() < prompt);

        // Woken by a commit.
        let waiter = {
            let namespace = namespace.clone();
            tokio::spawn(async move { wait_for_commit(&namespace, 1, long).await.unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "nothing to report yet");
        let started = Instant::now();
        commit(2).await;
        assert!(tokio::time::timeout(prompt, waiter).await.unwrap().unwrap());
        assert!(started.elapsed() < prompt);

        // Nothing happens: false once the time is up.
        let started = Instant::now();
        assert!(
            !wait_for_commit(&namespace, 2, Duration::from_millis(200))
                .await
                .unwrap()
        );
        assert!(started.elapsed() >= Duration::from_millis(200));

        // A commit announced before the wait began, but after the value it was given, is
        // not missed.
        notifier.publish(id, 3);
        assert!(
            tokio::time::timeout(prompt, wait_for_commit(&namespace, 2, long))
                .await
                .unwrap()
                .unwrap()
        );
    }
}
