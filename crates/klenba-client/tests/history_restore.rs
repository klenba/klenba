//! Running a restore: asking first, one turn with the sync, and finishing an interrupted
//! one. Over a real test server, whose clock the tests move so changes are apart in time.

mod common;

use std::time::Duration;

use common::Computer;
use klenba_client::ErrorKind;
use klenba_client::history::plan::Target;
use klenba_client::history::run::{Restore, history, restore};
use klenba_client::history::versions::file_history;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::lock::take_sync_lock;
use klenba_client::sync::run::Options;
use klenba_server::testing::{START, TestServer};

fn path(p: &str) -> Vec<String> {
    p.split('/').map(String::from).collect()
}

/// Restores as a script would: nobody at a terminal.
async fn restore_yes(c: &Computer, p: &str, target: Target) -> Restore {
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    restore(&c.paths, c.store(), &path(p), target, true, &mut quiet)
        .await
        .unwrap()
}

async fn one_computer() -> (TestServer, Computer) {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    (server, laptop)
}

#[tokio::test]
async fn a_restore_asks_first() {
    let (server, a) = one_computer().await;
    a.write("docs/a.txt", "first");
    a.synced().await;
    server.clock.advance(60);
    a.write("docs/a.txt", "second");
    a.synced().await;

    // Declined at a terminal: nothing changes.
    let mut no = ScriptedPrompt::new(|_: &str, _: &[String]| Some("n".into())).at_terminal();
    let err = restore(
        &a.paths,
        a.store(),
        &path("docs/a.txt"),
        Target::Version(1),
        false,
        &mut no,
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Aborted);
    assert!(
        no.transcript()
            .contains("Restoring docs/a.txt to version 1:"),
        "{}",
        no.transcript()
    );
    assert!(
        no.transcript()
            .contains("1 file put back to an earlier version")
    );
    assert_eq!(no.asked, vec!["Go ahead? [y/N] "]);

    // A script without --yes: refused, nothing changes.
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    let err = restore(
        &a.paths,
        a.store(),
        &path("docs/a.txt"),
        Target::Version(1),
        false,
        &mut quiet,
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NeedsConfirmation);
    assert!(err.to_string().contains("--yes"), "{err}");
    a.synced().await;
    assert_eq!(a.read("docs/a.txt"), "second");

    // Yes: put back, and in the folder when the command ends.
    let mut yes = ScriptedPrompt::new(|_: &str, _: &[String]| Some("y".into())).at_terminal();
    let done = restore(
        &a.paths,
        a.store(),
        &path("docs/a.txt"),
        Target::Version(1),
        false,
        &mut yes,
    )
    .await
    .unwrap();
    assert_eq!(done.done, 1);
    assert_eq!(a.read("docs/a.txt"), "first");

    // Already as it was.
    let nothing = restore_yes(&a, "docs/a.txt", Target::Version(1)).await;
    assert_eq!(nothing.done, 0);
}

#[tokio::test]
async fn a_restore_is_a_sync() {
    let (server, a) = one_computer().await;
    let b = Computer::new("desktop");
    b.log_in(&server, "bob").await;
    a.write("notes.txt", "kept");
    a.synced().await;
    b.synced().await;
    server.clock.advance(60);

    // An edit not yet synced is saved as a version before the restore replaces it.
    a.write("notes.txt", "unsynced edit");
    let done = restore_yes(&a, "notes.txt", Target::Version(1)).await;
    assert_eq!(done.done, 1);
    assert_eq!(a.read("notes.txt"), "kept");
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    let h = history(&a.paths, a.store(), &mut quiet).await.unwrap();
    let versions = file_history(&h, &path("notes.txt")).unwrap();
    assert_eq!(versions.versions.len(), 3, "kept, the edit, kept again");
    assert_eq!(versions.current, Some(3));
    // The edit can itself be restored.
    restore_yes(&a, "notes.txt", Target::Version(2)).await;
    assert_eq!(a.read("notes.txt"), "unsynced edit");

    // The other computer gets it like any other change.
    b.synced().await;
    assert_eq!(b.read("notes.txt"), "unsynced edit");

    // A sync already running (here: its lock held) is waited for.
    let held = take_sync_lock(&a.paths, &mut || {}).await.unwrap();
    let (paths, store) = (a.paths.clone(), a.store());
    let running = tokio::spawn(async move {
        let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
        restore(
            &paths,
            store,
            &path("notes.txt"),
            Target::Version(1),
            true,
            &mut quiet,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!running.is_finished(), "the restore waits for its turn");
    drop(held);
    assert_eq!(running.await.unwrap().unwrap().done, 1);
    assert_eq!(a.read("notes.txt"), "kept");
}

#[tokio::test]
async fn a_restore_that_stops_at_the_first_sync_changes_nothing() {
    let (server, a) = one_computer().await;
    for i in 0..10 {
        a.write(&format!("f{i}.txt"), "content");
    }
    a.synced().await;
    server.clock.advance(60);
    a.write("f0.txt", "changed");
    a.synced().await;
    // Ten files deleted here: the sync before the restore needs confirming, so it stops.
    for i in 0..10 {
        a.remove(&format!("f{i}.txt"));
    }
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    let err = restore(
        &a.paths,
        a.store(),
        &path("f0.txt"),
        Target::Version(1),
        true,
        &mut quiet,
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NeedsConfirmation);
    assert!(err.to_string().contains("run `klenba sync`"), "{err}");
    assert!(!a.path("f0.txt").exists(), "nothing restored");
}

#[tokio::test]
async fn an_interrupted_restore_is_finished_by_the_next() {
    let (server, a) = one_computer().await;
    for i in 0..5 {
        a.write(&format!("Photos/p{i}.jpg"), &format!("photo {i}"));
    }
    a.synced().await;
    server.clock.advance(120);
    let before_deleting = START + 60;
    for i in 0..5 {
        a.remove(&format!("Photos/p{i}.jpg"));
    }
    a.sync_with(&Options {
        allow_deletes: true,
        ..Default::default()
    })
    .await
    .unwrap();

    // As if a restore of the folder stopped after its first commits: two files are back.
    restore_yes(&a, "Photos/p0.jpg", Target::Last).await;
    restore_yes(&a, "Photos/p1.jpg", Target::Last).await;

    let second = restore_yes(&a, "Photos", Target::Before(before_deleting)).await;
    assert_eq!(
        second.summary.brought_back.len(),
        3,
        "only what was not done yet"
    );
    assert_eq!(second.done, 3);
    assert_eq!(
        a.tree(),
        common::tree(&[
            ("Photos/", ""),
            ("Photos/p0.jpg", "photo 0"),
            ("Photos/p1.jpg", "photo 1"),
            ("Photos/p2.jpg", "photo 2"),
            ("Photos/p3.jpg", "photo 3"),
            ("Photos/p4.jpg", "photo 4"),
        ])
    );
}
