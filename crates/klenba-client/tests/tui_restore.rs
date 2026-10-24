//! The screen's restore, over a real test server: the same plan, question and result as
//! `klenba restore`, with the keys pressed by the test.

mod common;

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use common::Computer;
use klenba_client::history::run::{Snapshot, snapshot};
use klenba_client::history::versions::file_history;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::run::Options;
use klenba_client::tui::model::{Command, Focus, Key, Panel, State};
use klenba_client::tui::prompt::Msg;
use klenba_client::tui::{Jobs, news};
use klenba_server::testing::TestServer;

async fn one_computer() -> (TestServer, Computer) {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    (server, laptop)
}

async fn opened(c: &Computer) -> Snapshot {
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    snapshot(&c.paths, c.store(), &mut quiet).await.unwrap()
}

fn jobs(c: &Computer) -> (Jobs, Receiver<Msg>) {
    let (tx, rx) = channel();
    let handle = tokio::runtime::Handle::current();
    (Jobs::new(handle, c.paths.clone(), c.store(), tx), rx)
}

/// Presses `keys`, which must end in a restore, and runs it, answering its question with
/// `answer`. Returns the lines of the confirmation and the final panel.
async fn restore_with_keys(
    c: &Computer,
    state: &mut State,
    data: &mut Snapshot,
    keys: &[Key],
    answer: Key,
) -> (Vec<String>, Vec<String>) {
    let (jobs, rx) = jobs(c);
    let mut command = None;
    for key in keys {
        command = state.update(data, *key).or(command);
    }
    let Some(Command::Restore { path, target }) = command else {
        panic!("the keys did not ask for a restore: {command:?}");
    };
    jobs.restore(path, target);
    let mut waiting = None;
    let mut asked = Vec::new();
    loop {
        let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60)))
            .expect("the job went quiet");
        let refresh = news(state, data, &mut waiting, msg);
        if let Some(Panel::Confirm { lines }) = &state.panel {
            asked = lines.clone();
            let Some(Command::Reply(reply)) = state.update(data, answer) else {
                panic!("the answer was not sent");
            };
            waiting.take().unwrap().send(reply).unwrap();
        }
        if let Some(Panel::Done { lines }) = &state.panel {
            let lines = lines.clone();
            // The quiet refresh after a restore.
            if refresh {
                jobs.refresh();
                let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60)))
                    .unwrap();
                news(state, data, &mut waiting, msg);
            }
            return (asked, lines);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn restoring_a_version_from_the_screen() {
    let (server, a) = one_computer().await;
    for content in ["one", "two", "three", "four"] {
        a.write("docs/report.txt", content);
        a.synced().await;
        server.clock.advance(60);
    }
    let mut data = opened(&a).await;
    let mut state = State::new(&data);

    // docs, then its file (a deleted or live one is a file: enter picks it), then the
    // second line of its versions: newest first, so version 3; one more down is 2.
    let keys = [Key::Enter, Key::Enter, Key::Down, Key::Down, Key::Enter];
    assert_eq!(state.focus, Focus::Items);
    let (asked, done) = restore_with_keys(&a, &mut state, &mut data, &keys, Key::Char('y')).await;

    assert_eq!(
        asked[0], "Restoring docs/report.txt to version 2:",
        "{asked:?}"
    );
    assert!(
        asked.iter().any(|l| l.contains("1 file put back")),
        "{asked:?}"
    );
    assert!(done.contains(&"Restored.".to_owned()), "{done:?}");
    assert_eq!(a.read("docs/report.txt"), "two");
    // The screen already shows what the restore saved.
    let versions = file_history(&data.history, &["docs".into(), "report.txt".into()]).unwrap();
    assert_eq!(
        versions.versions.len(),
        5,
        "version 5 holds version 2's content"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn declining_changes_nothing() {
    let (server, a) = one_computer().await;
    a.write("a.txt", "first");
    a.synced().await;
    server.clock.advance(60);
    a.write("a.txt", "second");
    a.synced().await;
    let mut data = opened(&a).await;
    let before = data.history.len();
    let mut state = State::new(&data);

    // a.txt is the only item: enter picks the file; the older version is the second line.
    let keys = [Key::Enter, Key::Down, Key::Enter];
    let (asked, done) = restore_with_keys(&a, &mut state, &mut data, &keys, Key::Char('n')).await;

    assert_eq!(asked[0], "Restoring a.txt to version 1:");
    assert!(
        done.iter().any(|l| l.contains("nothing was restored")),
        "{done:?}"
    );
    assert_eq!(a.read("a.txt"), "second");
    assert_eq!(
        data.history.len(),
        before,
        "nothing was saved on the server"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn restoring_a_folder_after_a_mass_deletion() {
    let (server, a) = one_computer().await;
    for i in 0..5 {
        a.write(&format!("Photos/p{i}.jpg"), &format!("photo {i}"));
    }
    a.synced().await;
    server.clock.advance(120);
    for i in 0..5 {
        a.remove(&format!("Photos/p{i}.jpg"));
    }
    a.sync_with(&Options {
        allow_deletes: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let mut data = opened(&a).await;
    let mut state = State::new(&data);
    // Photos is selected: its changes are shown, newest first, so the deletion is the
    // first line. Tab goes to them.
    let keys = [Key::Tab, Key::Enter];
    let (asked, done) = restore_with_keys(&a, &mut state, &mut data, &keys, Key::Char('y')).await;

    assert!(
        asked[0].starts_with("Restoring Photos as it was at "),
        "{asked:?}"
    );
    assert!(
        asked.iter().any(|l| l.contains("5 files brought back")),
        "{asked:?}"
    );
    assert!(done.contains(&"Restored.".to_owned()), "{done:?}");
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

#[tokio::test(flavor = "multi_thread")]
async fn a_revision_saved_elsewhere_appears_after_a_refresh() {
    let (server, a) = one_computer().await;
    let b = Computer::new("desktop");
    b.log_in(&server, "bob").await;
    a.write("one.txt", "1");
    a.synced().await;
    let mut data = opened(&a).await;
    let mut state = State::new(&data);
    assert_eq!(state.items.len(), 1);

    b.synced().await;
    b.write("two.txt", "2");
    b.synced().await;
    assert_eq!(state.items.len(), 1, "not before a refresh");

    let (jobs, rx) = jobs(&a);
    assert_eq!(state.update(&data, Key::Char('r')), Some(Command::Refresh));
    jobs.refresh();
    let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60))).unwrap();
    news(&mut state, &mut data, &mut None, msg);
    assert_eq!(state.items.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn already_as_it_was_changes_nothing() {
    let (server, a) = one_computer().await;
    a.write("a.txt", "only");
    a.synced().await;
    server.clock.advance(60);
    let mut data = opened(&a).await;
    let mut state = State::new(&data);

    let keys = [Key::Enter, Key::Enter];
    let (asked, done) = restore_with_keys(&a, &mut state, &mut data, &keys, Key::Char('y')).await;

    assert!(asked.is_empty(), "nothing to ask about: {asked:?}");
    assert!(
        done.iter().any(|l| l.contains("already as it was")),
        "{done:?}"
    );
    assert!(!done.contains(&"Restored.".to_owned()), "{done:?}");
    assert_eq!(a.read("a.txt"), "only");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_that_cannot_finish_restores_nothing_and_the_screen_stays_open() {
    let (mut server, a) = one_computer().await;
    a.write("a.txt", "first");
    a.synced().await;
    server.clock.advance(60);
    a.write("a.txt", "second");
    a.synced().await;
    let mut data = opened(&a).await;
    let mut state = State::new(&data);
    server.stop().await;

    let keys = [Key::Enter, Key::Down, Key::Enter];
    let (_, done) = restore_with_keys(&a, &mut state, &mut data, &keys, Key::Char('y')).await;

    let said = done.join("\n");
    assert!(said.contains("nothing was restored"), "{said}");
    assert!(!state.busy && !state.quit);
    assert_eq!(a.read("a.txt"), "second");
}

#[test]
fn paths_the_server_refused_are_listed_with_why() {
    use klenba_client::history::run::Restore;

    let mut state = State::new(&Snapshot::default());
    let mut data = Snapshot::default();
    state.busy = true;
    state.panel = Some(Panel::Working { lines: vec![] });
    let done = Restore {
        done: 1,
        refused: vec!["docs/a.txt: it changed meanwhile".into()],
        ..Restore::default()
    };
    news(
        &mut state,
        &mut data,
        &mut None,
        Msg::Restored(Box::new(Ok(done))),
    );
    let Some(Panel::Done { lines }) = &state.panel else {
        panic!("{:?}", state.panel);
    };
    assert!(lines.contains(&"docs/a.txt: it changed meanwhile".to_owned()));
    assert!(
        lines.iter().any(|l| l.contains("not restored")),
        "{lines:?}"
    );
    assert!(!lines.contains(&"Restored.".to_owned()));
    assert!(!state.busy);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_load_fills_the_screen_that_was_opened_empty() {
    let (_server, a) = one_computer().await;
    a.write("one.txt", "1");
    a.synced().await;
    let mut data = Snapshot::default();
    let mut state = State::loading();
    assert!(state.items.is_empty() && state.busy);

    let (jobs, rx) = jobs(&a);
    jobs.refresh();
    let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60))).unwrap();
    assert!(!news(&mut state, &mut data, &mut None, msg));
    assert_eq!(state.items.len(), 1);
    assert!(!state.busy && !state.loading && state.panel.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_first_load_is_said_on_the_screen() {
    let (server, a) = one_computer().await;
    drop(server);
    let mut data = Snapshot::default();
    let mut state = State::loading();

    let (jobs, rx) = jobs(&a);
    jobs.refresh();
    let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60))).unwrap();
    news(&mut state, &mut data, &mut None, msg);
    let Some(Panel::Done { lines }) = &state.panel else {
        panic!("no message: {:?}", state.panel);
    };
    assert!(
        lines[0].starts_with("Could not fetch the history"),
        "{lines:?}"
    );
    assert!(!state.busy);
}
