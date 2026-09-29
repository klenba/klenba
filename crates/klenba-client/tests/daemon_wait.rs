//! The daemon's long poll against a real server.

mod common;

use std::time::Duration;

use common::Computer;
use klenba_client::daemon::wait::{WaitTiming, wait_for_changes};
use klenba_client::sync::run::Syncer;
use klenba_server::testing::TestServer;
use tokio::sync::{mpsc, watch};

#[tokio::test]
async fn a_commit_from_another_device_wakes_the_waiter() {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    b.synced().await;

    let syncer = Syncer::open(&b.paths, b.store()).await.unwrap();
    let (cursor_tx, cursor_rx) = watch::channel(syncer.cursor().await.unwrap());
    let (tx, mut changes) = mpsc::unbounded_channel();
    let timing = WaitTiming {
        hold: Duration::from_secs(1),
        ..WaitTiming::default()
    };
    let waiter = tokio::spawn(wait_for_changes(
        syncer.session().client.clone(),
        syncer.session().config.namespace_id,
        cursor_rx,
        tx,
        timing,
    ));

    // Nothing happens: the one-second polls time out and the waiter keeps asking.
    assert!(
        tokio::time::timeout(Duration::from_millis(2500), changes.recv())
            .await
            .is_err()
    );

    // The laptop commits: the waiter says so, promptly.
    a.write("new.txt", "from the laptop");
    a.synced().await;
    let woke = tokio::time::timeout(Duration::from_secs(3), changes.recv()).await;
    assert_eq!(woke.unwrap(), Some(()));

    // Once the desktop has pulled, the waiter is quiet again until the next commit.
    b.synced().await;
    cursor_tx.send(syncer.cursor().await.unwrap()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(2500), changes.recv())
            .await
            .is_err()
    );
    a.write("second.txt", "again");
    a.synced().await;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), changes.recv())
            .await
            .is_ok()
    );

    drop(changes);
    waiter.abort();
    syncer.close().await;
}
