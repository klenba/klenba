//! `klenba tui`: a full-screen way to look through the folder's history and put things
//! back.
//!
//! ```text
//! keys -> model::State::update -> Command -> job on its own thread -> Msg -> State -> view
//! ```
//!
//! The screen never waits on the network: fetching, restoring and the status all run as
//! jobs, which talk to the screen through [`prompt::TuiPrompt`] and answer with a
//! [`prompt::Msg`]. A restore is `history::run::restore`, unchanged, so what it shows and
//! does is what `klenba restore` shows and does.

pub mod model;
pub mod prompt;
pub mod term;
pub mod view;

use std::io::IsTerminal;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};

use self::model::{Command, Key, Panel, State, StatusView, Typed};
use self::prompt::{Capture, Msg, TuiPrompt};
use crate::account;
use crate::config::{self, AccountConfig, Paths};
use crate::error::{Error, Result};
use crate::history::plan::Target;
use crate::history::run::{self, Snapshot};
use crate::keystore::KeyStore;

/// How long the screen waits for a key before looking for news from a job.
const TICK: Duration = Duration::from_millis(50);

/// Whether `klenba tui` can start: at a terminal, and signed in. Nothing is fetched or
/// changed before this passes.
pub fn check_start(paths: &Paths, at_terminal: bool) -> Result<AccountConfig> {
    if !at_terminal {
        return Err(Error::usage(
            "klenba tui needs a terminal; use `klenba history` and `klenba restore` in scripts",
        ));
    }
    config::require(paths)
}

/// Opens the screen at once, with a loading panel, and fetches the history as a job: a
/// large history takes seconds, and a blank terminal looks like a hang. A question about
/// the keychain is asked on the screen, and a failure is shown there.
pub async fn run(paths: &Paths, store: Arc<dyn KeyStore>) -> Result<()> {
    check_start(
        paths,
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
    )?;
    let (tx, rx) = channel();
    let jobs = Jobs::new(tokio::runtime::Handle::current(), paths.clone(), store, tx);
    jobs.refresh();
    let abandoned = tokio::task::block_in_place(|| {
        let (mut terminal, _given_back) = term::take();
        events(&mut terminal, Snapshot::default(), &jobs, &rx)
    })?;
    if abandoned {
        // A job was left running by ctrl-c. It would hold the process open until it
        // finished, which is what ctrl-c is not for.
        std::process::exit(130);
    }
    Ok(())
}

/// Work done off the screen's thread.
pub struct Jobs {
    handle: tokio::runtime::Handle,
    paths: Paths,
    store: Arc<dyn KeyStore>,
    tx: Sender<Msg>,
    work: Sender<Work>,
}

/// Something for the jobs thread to do.
type Work = Box<dyn FnOnce() + Send>;

impl Jobs {
    /// Starts the one thread that runs every job, one after another.
    pub fn new(
        handle: tokio::runtime::Handle,
        paths: Paths,
        store: Arc<dyn KeyStore>,
        tx: Sender<Msg>,
    ) -> Jobs {
        let (work, queue) = channel::<Work>();
        // One thread for all of them, not a thread from the runtime's pool for each: the
        // allocator keeps what a thread frees for that thread, so a refresh on another
        // thread than the last could not reuse the memory the last one gave back, and each
        // refresh of a large history added hundreds of megabytes.
        std::thread::Builder::new()
            .name("klenba-tui-jobs".into())
            .spawn(move || {
                for job in queue {
                    job();
                }
            })
            .expect("a thread can be started");
        Jobs {
            handle,
            paths,
            store,
            tx,
            work,
        }
    }

    fn spawn(
        &self,
        job: impl FnOnce(tokio::runtime::Handle, Paths, Arc<dyn KeyStore>, Sender<Msg>) + Send + 'static,
    ) {
        let (handle, paths, store, tx) = (
            self.handle.clone(),
            self.paths.clone(),
            self.store.clone(),
            self.tx.clone(),
        );
        let _ = self
            .work
            .send(Box::new(move || job(handle, paths, store, tx)));
    }

    pub fn refresh(&self) {
        self.spawn(|handle, paths, store, tx| {
            let mut prompt = TuiPrompt::new(tx.clone());
            let got = handle.block_on(run::snapshot(&paths, store, &mut prompt));
            let _ = tx.send(Msg::Loaded(got));
        });
    }

    pub fn status(&self) {
        self.spawn(|handle, paths, store, tx| {
            let mut prompt = Capture::new(tx.clone());
            let got = handle.block_on(async {
                account::status(&paths, &mut prompt, store.clone(), false).await?;
                prompt.lines.push(String::new());
                prompt.lines.push("Computers:".into());
                account::list_devices(&paths, &mut prompt, store).await?;
                Ok(std::mem::take(&mut prompt.lines))
            });
            let _ = tx.send(Msg::Status(got));
        });
    }

    pub fn restore(&self, path: Vec<String>, target: Target) {
        self.spawn(move |handle, paths, store, tx| {
            let mut prompt = TuiPrompt::new(tx.clone());
            // Asking is the prompt's job: the person is shown what the restore will do
            // and answers there, as at the command line.
            let got = handle.block_on(run::restore(
                &paths,
                store,
                &path,
                target,
                false,
                &mut prompt,
            ));
            let _ = tx.send(Msg::Restored(Box::new(got)));
        });
    }
}

fn key(event: &event::KeyEvent) -> Option<Key> {
    if event.kind != KeyEventKind::Press {
        return None;
    }
    Some(match event.code {
        KeyCode::Char('c') if event.modifiers.contains(KeyModifiers::CONTROL) => Key::Interrupt,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        _ => return None,
    })
}

/// The screen's loop. Returns whether a job was still running when the person left.
fn events(
    terminal: &mut DefaultTerminal,
    mut data: Snapshot,
    jobs: &Jobs,
    rx: &Receiver<Msg>,
) -> Result<bool> {
    let io = |e: std::io::Error| Error::other(format!("the terminal failed: {e}"));
    let mut state = State::loading();
    // Where a job's question is answered.
    let mut waiting: Option<Sender<Option<String>>> = None;
    loop {
        terminal.draw(|f| view::draw(f, &state)).map_err(io)?;
        while let Ok(msg) = rx.try_recv() {
            if news(&mut state, &mut data, &mut waiting, msg) {
                jobs.refresh();
            }
        }
        if event::poll(TICK).map_err(io)?
            && let Event::Key(pressed) = event::read().map_err(io)?
            && let Some(pressed) = key(&pressed)
        {
            match state.update(&data, pressed) {
                Some(Command::Quit) => return Ok(state.busy),
                Some(Command::Reply(answer)) => {
                    if let Some(reply) = waiting.take() {
                        let _ = reply.send(answer);
                    }
                }
                Some(Command::Refresh) => {
                    working(&mut state, "Fetching the history...");
                    jobs.refresh();
                }
                Some(Command::LoadStatus) => {
                    working(&mut state, "Fetching the status...");
                    jobs.status();
                }
                Some(Command::Restore { path, target }) => jobs.restore(path, target),
                None => {}
            }
        }
        if !state.busy {
            state.settle(&data);
        }
        if state.quit {
            return Ok(state.busy);
        }
    }
}

fn working(state: &mut State, text: &str) {
    state.busy = true;
    state.panel = Some(Panel::Working {
        lines: vec![text.to_owned()],
    });
}

/// Takes in what a job reported. Returns whether the history should be fetched again
/// quietly: after a restore, which adds revisions.
pub fn news(
    state: &mut State,
    data: &mut Snapshot,
    waiting: &mut Option<Sender<Option<String>>>,
    msg: Msg,
) -> bool {
    let said = |state: &mut State| match state.panel.take() {
        Some(Panel::Working { lines }) => lines,
        other => {
            state.panel = other;
            Vec::new()
        }
    };
    match msg {
        Msg::Say(text) => {
            if let Some(Panel::Working { lines }) = &mut state.panel {
                lines.extend(text.lines().map(str::to_owned));
            }
        }
        Msg::Ask { label, reply } => {
            let lines = said(state);
            *waiting = Some(reply);
            state.panel = Some(if label.contains("[y/N]") {
                Panel::Confirm { lines }
            } else {
                Panel::Input {
                    lines,
                    label,
                    text: String::new(),
                }
            });
        }
        Msg::Secret { label, reply } => {
            *waiting = Some(reply);
            state.panel = Some(Panel::Secret {
                label,
                text: Typed::default(),
            });
        }
        Msg::Loaded(Ok(fresh)) => {
            *data = fresh;
            state.loading = false;
            state.reload(data);
            if matches!(state.panel, Some(Panel::Working { .. })) {
                state.panel = None;
            }
            state.busy = false;
        }
        Msg::Loaded(Err(e)) => {
            state.busy = false;
            state.loading = false;
            state.panel = Some(Panel::Done {
                lines: vec![format!("Could not fetch the history: {e}")],
            });
        }
        Msg::Status(Ok(lines)) => {
            state.status = StatusView {
                loaded: true,
                lines,
                old: false,
                error: None,
            };
            state.busy = false;
            state.panel = None;
        }
        Msg::Status(Err(e)) => {
            state.status.old = state.status.loaded;
            state.status.error = Some(e.to_string());
            state.status.loaded = true;
            state.busy = false;
            state.panel = None;
        }
        Msg::Restored(done) => {
            let mut lines = said(state);
            match *done {
                Ok(done) => {
                    lines.extend(done.refused.iter().cloned());
                    if !done.refused.is_empty() {
                        lines.push("Some paths were not restored (listed above).".into());
                    } else if done.done > 0 {
                        lines.push("Restored.".into());
                    }
                }
                Err(e) => lines.push(e.to_string()),
            }
            state.busy = false;
            state.panel = Some(Panel::Done { lines });
            // A restore adds revisions; the screen asks again quietly.
            return true;
        }
    }
    false
}
