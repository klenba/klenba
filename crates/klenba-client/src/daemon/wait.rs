//! Waiting for the server: a long poll on `POST /v1/wait` with the cursor of the last pull.
//! It returns as soon as another device commits to the account's namespace, or empty after
//! the timeout, and then it asks again.

use std::collections::BTreeMap;
use std::time::Duration;

use klenba_core::NamespaceId;
use tokio::sync::{mpsc, watch};

use crate::api::Client;

/// How long the server holds each request, and how long past that a request that has not
/// answered counts as a dead connection (a laptop changing networks).
#[derive(Debug, Clone, Copy)]
pub struct WaitTiming {
    pub hold: Duration,
    pub grace: Duration,
    pub backoff_first: Duration,
    pub backoff_max: Duration,
}

impl Default for WaitTiming {
    fn default() -> WaitTiming {
        WaitTiming {
            hold: Duration::from_secs(50),
            grace: Duration::from_secs(15),
            backoff_first: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
        }
    }
}

/// Waits on the server until the daemon stops, sending `()` whenever the namespace has
/// moved past `cursor`. After each notice it waits for the cursor to move (the daemon's
/// next pull) before asking again, so a notice is never repeated in a loop. Errors are
/// retried with backoff; the daemon's cycles decide whether it is offline.
pub async fn wait_for_changes(
    client: Client,
    namespace: NamespaceId,
    mut cursor: watch::Receiver<u64>,
    changes: mpsc::UnboundedSender<()>,
    timing: WaitTiming,
) {
    let mut failures: u32 = 0;
    loop {
        let since = *cursor.borrow_and_update();
        let request = client.wait(
            BTreeMap::from([(namespace, since)]),
            Some(timing.hold.as_secs()),
        );
        match tokio::time::timeout(timing.hold + timing.grace, request).await {
            Ok(Ok(changed)) => {
                failures = 0;
                if changed.contains(&namespace) {
                    if changes.send(()).is_err() {
                        return;
                    }
                    // Wait for the pull this notice leads to, but not forever.
                    let _ = tokio::time::timeout(timing.backoff_max, cursor.changed()).await;
                }
            }
            Ok(Err(_)) | Err(_) => {
                failures += 1;
                let wait = timing.backoff_first * 2u32.saturating_pow(failures.min(16) - 1);
                tokio::time::sleep(wait.min(timing.backoff_max)).await;
            }
        }
        if changes.is_closed() {
            return;
        }
    }
}
