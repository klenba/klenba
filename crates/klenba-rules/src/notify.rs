//! Telling long-poll waiters that a namespace changed, behind a trait so it can work
//! across processes later (Postgres `LISTEN`/`NOTIFY`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use klenba_core::NamespaceId;
use tokio::sync::watch;

/// Carries each namespace's latest sequence value to whoever is waiting on it.
///
/// A receiver always holds the latest published value, so a publish that happens just
/// before someone starts waiting is not missed: waiters compare against it first.
pub trait Notifier: Clone + Send + Sync + 'static {
    fn publish(&self, namespace: NamespaceId, seq: u64);
    fn subscribe(&self, namespace: NamespaceId) -> watch::Receiver<u64>;
}

/// Notifications within this process.
#[derive(Clone, Default)]
pub struct LocalNotifier {
    channels: Arc<Mutex<HashMap<NamespaceId, watch::Sender<u64>>>>,
}

impl LocalNotifier {
    fn sender(&self, namespace: NamespaceId) -> watch::Sender<u64> {
        let mut channels = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        channels
            .entry(namespace)
            .or_insert_with(|| watch::channel(0).0)
            .clone()
    }
}

impl Notifier for LocalNotifier {
    fn publish(&self, namespace: NamespaceId, seq: u64) {
        self.sender(namespace).send_if_modified(|latest| {
            let newer = seq > *latest;
            if newer {
                *latest = seq;
            }
            newer
        });
    }

    fn subscribe(&self, namespace: NamespaceId) -> watch::Receiver<u64> {
        self.sender(namespace).subscribe()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_publish_wakes_a_waiter() {
        let notifier = LocalNotifier::default();
        let ns = NamespaceId::from_bytes([1; 16]);
        let mut rx = notifier.subscribe(ns);
        let publisher = notifier.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            publisher.publish(ns, 7);
        });
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*rx.borrow(), 7);
    }

    #[tokio::test]
    async fn a_publish_just_before_waiting_is_not_missed() {
        let notifier = LocalNotifier::default();
        let ns = NamespaceId::from_bytes([1; 16]);
        notifier.publish(ns, 5);
        let rx = notifier.subscribe(ns);
        assert_eq!(*rx.borrow(), 5);
    }

    #[tokio::test]
    async fn older_values_never_replace_newer_ones() {
        let notifier = LocalNotifier::default();
        let ns = NamespaceId::from_bytes([1; 16]);
        notifier.publish(ns, 9);
        notifier.publish(ns, 4);
        assert_eq!(*notifier.subscribe(ns).borrow(), 9);
        assert_eq!(
            *notifier
                .subscribe(NamespaceId::from_bytes([2; 16]))
                .borrow(),
            0
        );
    }
}
