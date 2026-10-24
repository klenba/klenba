//! The screen's status view: what `klenba status` and `klenba devices` show, read-only,
//! and what it does when the server cannot be reached.

mod common;

use std::sync::mpsc::channel;
use std::time::Duration;

use common::Computer;
use klenba_client::history::run::Snapshot;
use klenba_client::tui::model::{Command, Key, Panel, State, Tab};
use klenba_client::tui::prompt::Msg;
use klenba_client::tui::{Jobs, news};
use klenba_server::testing::TestServer;

/// Opens the status tab and waits for the answer.
async fn status_of(c: &Computer, state: &mut State) {
    let data = Snapshot::default();
    let (tx, rx) = channel();
    let jobs = Jobs::new(
        tokio::runtime::Handle::current(),
        c.paths.clone(),
        c.store(),
        tx,
    );
    assert_eq!(
        state.update(&data, Key::Char('r')),
        Some(Command::LoadStatus)
    );
    state.busy = true;
    state.panel = Some(Panel::Working { lines: vec![] });
    jobs.status();
    let msg = tokio::task::block_in_place(|| rx.recv_timeout(Duration::from_secs(60))).unwrap();
    assert!(matches!(msg, Msg::Status(_)));
    news(state, &mut Snapshot::default(), &mut None, msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_computers_are_listed_and_this_one_is_marked() {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    let desktop = Computer::new("desktop");
    desktop.log_in(&server, "bob").await;

    let mut state = State::new(&Snapshot::default());
    state.tab = Tab::Status;
    status_of(&laptop, &mut state).await;

    let said = state.status.lines.join("\n");
    assert!(said.contains("Signed in as bob"), "{said}");
    assert!(said.contains("Storage:"), "{said}");
    assert!(said.contains("Computers:"), "{said}");
    let this = said
        .lines()
        .find(|l| l.contains("laptop") && l.contains("last seen"))
        .expect(&said);
    assert!(this.contains("(this computer)"), "{said}");
    let other = said
        .lines()
        .find(|l| l.contains("desktop") && l.contains("last seen"))
        .expect(&said);
    assert!(!other.contains("(this computer)"), "{said}");
    assert!(state.status.loaded && !state.status.old && state.status.error.is_none());
    assert!(!state.busy && state.panel.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_keeps_what_was_known_marked_old() {
    let mut server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    let mut state = State::new(&Snapshot::default());
    state.tab = Tab::Status;
    status_of(&laptop, &mut state).await;
    let known = state.status.lines.clone();
    assert!(!known.is_empty());

    server.stop().await;
    status_of(&laptop, &mut state).await;

    assert!(state.status.error.is_some());
    assert!(state.status.old, "marked as old");
    assert_eq!(state.status.lines, known, "what it had is kept");
    assert!(!state.busy && state.panel.is_none(), "the screen is usable");
}
