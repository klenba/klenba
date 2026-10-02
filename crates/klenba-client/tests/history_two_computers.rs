//! Restores on one computer arriving on another, over a real test server whose clock the
//! tests move so each change has its own time.

mod common;

use std::time::{Duration, Instant};

use common::Computer;
use klenba_client::daemon::log::Log;
use klenba_client::daemon::machine::Timing;
use klenba_client::daemon::wait::WaitTiming;
use klenba_client::daemon::{self, DaemonOptions};
use klenba_client::history::plan::Target;
use klenba_client::history::run::restore;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::run::Options;
use klenba_client::sync::status::{self, DaemonState};
use klenba_server::testing::TestServer;
use tokio::sync::oneshot;

fn path(p: &str) -> Vec<String> {
    p.split('/').map(String::from).collect()
}

async fn restore_yes(c: &Computer, p: &str, target: Target) -> usize {
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    restore(&c.paths, c.store(), &path(p), target, true, &mut quiet)
        .await
        .unwrap_or_else(|e| panic!("restoring {p}: {e}"))
        .done
}

async fn two_computers() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    (server, a, b)
}

/// The server's time now, in Unix seconds.
fn now(server: &TestServer) -> i64 {
    server.clock.now()
}

fn allowing_deletes() -> Options {
    Options {
        allow_deletes: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_deleted_file_and_an_earlier_version_arrive_elsewhere() {
    let (server, a, b) = two_computers().await;
    a.write("docs/report.txt", "draft");
    a.write("docs/old.txt", "old notes");
    a.synced().await;
    server.clock.advance(60);
    a.write("docs/report.txt", "final");
    a.remove("docs/old.txt");
    a.synced().await;
    b.synced().await;
    assert!(!b.path("docs/old.txt").exists());

    assert_eq!(restore_yes(&a, "docs/old.txt", Target::Last).await, 1);
    assert_eq!(
        restore_yes(&a, "docs/report.txt", Target::Version(1)).await,
        1
    );
    b.synced().await;
    assert_eq!(b.read("docs/old.txt"), "old notes");
    assert_eq!(b.read("docs/report.txt"), "draft");
    assert_eq!(a.tree(), b.tree());
}

#[tokio::test]
async fn a_folder_after_a_confirmed_mass_deletion() {
    let (server, a, b) = two_computers().await;
    for i in 0..30 {
        a.write(&format!("Photos/p{i:02}.jpg"), &format!("photo {i}"));
    }
    a.synced().await;
    b.synced().await;
    server.clock.advance(60);
    let before = now(&server);
    server.clock.advance(60);
    for i in 0..30 {
        a.remove(&format!("Photos/p{i:02}.jpg"));
    }
    a.sync_with(&allowing_deletes()).await.unwrap();
    b.sync_with(&allowing_deletes()).await.unwrap();
    assert_eq!(b.tree().len(), 1, "only the empty folder is left");

    assert_eq!(restore_yes(&a, "Photos", Target::Before(before)).await, 30);
    b.synced().await;
    assert_eq!(b.tree().len(), 31);
    assert_eq!(b.read("Photos/p07.jpg"), "photo 7");
    assert!(!b.tree().keys().any(|p| p.contains("conflicted copy")));
}

#[tokio::test]
async fn a_moved_file_comes_back_as_a_copy() {
    let (server, a, b) = two_computers().await;
    a.write("Photos/x.jpg", "the photo");
    a.mkdir("Archive");
    a.synced().await;
    server.clock.advance(60);
    let before = now(&server);
    server.clock.advance(60);
    a.rename("Photos/x.jpg", "Archive/x.jpg");
    a.synced().await;

    assert_eq!(restore_yes(&a, "Photos", Target::Before(before)).await, 1);
    b.synced().await;
    assert_eq!(b.read("Photos/x.jpg"), "the photo");
    assert_eq!(b.read("Archive/x.jpg"), "the photo", "the moved one stays");
}

#[tokio::test]
async fn a_restore_undone_by_another() {
    let (server, a, b) = two_computers().await;
    a.write("docs/a.txt", "one");
    a.write("docs/b.txt", "one");
    a.synced().await;
    server.clock.advance(60);
    let first = now(&server);
    server.clock.advance(60);
    a.write("docs/a.txt", "two");
    a.write("docs/b.txt", "two");
    a.synced().await;
    server.clock.advance(60);
    let before_mistake = now(&server);
    server.clock.advance(60);

    // Put back by mistake...
    assert_eq!(restore_yes(&a, "docs", Target::Before(first)).await, 2);
    assert_eq!(a.read("docs/a.txt"), "one");
    // ...and undone by restoring to just before it.
    assert_eq!(
        restore_yes(&a, "docs", Target::Before(before_mistake)).await,
        2
    );
    b.synced().await;
    assert_eq!(
        (b.read("docs/a.txt"), b.read("docs/b.txt")),
        ("two".into(), "two".into())
    );
}

#[tokio::test]
async fn a_restore_takes_turns_with_the_background_sync() {
    let (server, a, b) = two_computers().await;
    a.write("notes.txt", "first");
    a.synced().await;
    server.clock.advance(60);
    a.write("notes.txt", "second");
    a.synced().await;

    // The background sync runs on the laptop, cycling quickly.
    let (log, _) = Log::memory();
    let options = DaemonOptions {
        timing: Timing {
            quiet: Duration::from_millis(100),
            max_wait: Duration::from_millis(500),
            safety: Duration::from_millis(200),
            poll: Duration::from_millis(200),
            folder_recheck: Duration::from_millis(200),
            backoff_first: Duration::from_millis(100),
            backoff_max: Duration::from_millis(500),
            wake_jump: Duration::from_secs(60),
        },
        wait: WaitTiming {
            hold: Duration::from_secs(1),
            grace: Duration::from_secs(2),
            backoff_first: Duration::from_millis(100),
            backoff_max: Duration::from_millis(500),
        },
        tick: Duration::from_millis(20),
        log,
        ..DaemonOptions::default()
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let (paths, store) = (a.paths.clone(), a.store());
    let running = tokio::spawn(async move {
        daemon::run(&paths, store, options, async {
            let _ = stopped.await;
        })
        .await
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while status::read(&a.paths).map(|s| s.state) != Some(DaemonState::Idle) {
        assert!(Instant::now() < deadline, "the daemon never settled");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Restores while it cycles: each waits its turn, and nothing is duplicated.
    for _ in 0..3 {
        restore_yes(&a, "notes.txt", Target::Version(1)).await;
        assert_eq!(a.read("notes.txt"), "first");
        restore_yes(&a, "notes.txt", Target::Version(2)).await;
        assert_eq!(a.read("notes.txt"), "second");
    }
    let _ = stop.send(());
    running.await.unwrap().unwrap();
    b.synced().await;
    assert_eq!(b.read("notes.txt"), "second");
    assert_eq!(a.tree(), b.tree());
    assert_eq!(b.tree().len(), 1, "no conflicted copies: {:?}", b.tree());
}
