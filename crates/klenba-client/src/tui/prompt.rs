//! The screen's side of a job: a [`Prompt`] that sends what a job says and asks to the
//! screen, which shows it and sends the answer back.

use std::sync::mpsc::{Sender, channel};

use zeroize::Zeroizing;

use crate::error::{Error, ErrorKind, Result};
use crate::history::run::{Restore, Snapshot};
use crate::prompt::Prompt;

/// What the jobs tell the screen.
pub enum Msg {
    Say(String),
    Ask {
        label: String,
        reply: Sender<Option<String>>,
    },
    Secret {
        label: String,
        reply: Sender<Option<String>>,
    },
    Loaded(Result<Snapshot>),
    Status(Result<Vec<String>>),
    Restored(Box<Result<Restore>>),
}

pub struct TuiPrompt {
    tx: Sender<Msg>,
}

impl TuiPrompt {
    pub fn new(tx: Sender<Msg>) -> TuiPrompt {
        TuiPrompt { tx }
    }

    fn ask(&self, msg: impl FnOnce(Sender<Option<String>>) -> Msg) -> Result<String> {
        let (reply, answer) = channel();
        let stopped = || {
            Error::new(
                ErrorKind::Aborted,
                "stopped before finishing; nothing was changed",
            )
        };
        self.tx.send(msg(reply)).map_err(|_| stopped())?;
        // Waits for a person: a job runs on its own thread, never on the screen's.
        answer.recv().ok().flatten().ok_or_else(stopped)
    }
}

impl Prompt for TuiPrompt {
    fn secret(&mut self, label: &str) -> Result<Zeroizing<String>> {
        let label = label.to_owned();
        self.ask(|reply| Msg::Secret { label, reply })
            .map(Zeroizing::new)
    }

    fn line(&mut self, label: &str) -> Result<String> {
        let label = label.to_owned();
        self.ask(|reply| Msg::Ask { label, reply })
    }

    fn say(&mut self, text: &str) {
        let _ = self.tx.send(Msg::Say(text.to_owned()));
    }

    fn interactive(&self) -> bool {
        true
    }

    fn shows_progress(&self) -> bool {
        false
    }
}

/// A [`Prompt`] that keeps what is said, for the views that show the lines a command
/// prints, and passes questions on to the screen.
pub struct Capture {
    inner: TuiPrompt,
    pub lines: Vec<String>,
}

impl Capture {
    pub fn new(tx: Sender<Msg>) -> Capture {
        Capture {
            inner: TuiPrompt::new(tx),
            lines: Vec::new(),
        }
    }
}

impl Prompt for Capture {
    fn secret(&mut self, label: &str) -> Result<Zeroizing<String>> {
        self.inner.secret(label)
    }

    fn line(&mut self, label: &str) -> Result<String> {
        self.inner.line(label)
    }

    fn say(&mut self, text: &str) {
        self.lines.extend(text.lines().map(str::to_owned));
    }

    fn interactive(&self) -> bool {
        true
    }

    fn shows_progress(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn a_question_waits_for_the_screen_and_gets_its_answer() {
        let (tx, rx) = channel();
        let job = std::thread::spawn(move || TuiPrompt::new(tx).line("Go ahead? [y/N] "));
        match rx.recv().unwrap() {
            Msg::Ask { label, reply } => {
                assert_eq!(label, "Go ahead? [y/N] ");
                reply.send(Some("y".into())).unwrap();
            }
            _ => panic!("not a question"),
        }
        assert_eq!(job.join().unwrap().unwrap(), "y");
    }

    #[test]
    fn no_answer_stops_the_job() {
        let (tx, rx) = channel();
        let job = std::thread::spawn(move || TuiPrompt::new(tx).line("Go ahead? [y/N] "));
        match rx.recv().unwrap() {
            Msg::Ask { reply, .. } => reply.send(None).unwrap(),
            _ => panic!("not a question"),
        }
        assert_eq!(job.join().unwrap().unwrap_err().kind, ErrorKind::Aborted);
    }

    #[test]
    fn the_screen_asks_questions_but_draws_its_own_progress() {
        let (tx, _rx) = channel();
        let prompt = TuiPrompt::new(tx.clone());
        assert!(prompt.interactive(), "a restore asks instead of refusing");
        assert!(
            !prompt.shows_progress(),
            "a progress line would write over the screen"
        );
        assert!(!Capture::new(tx).shows_progress());
    }

    #[test]
    fn a_screen_that_is_gone_stops_the_job() {
        let (tx, rx) = channel();
        drop(rx);
        assert_eq!(
            TuiPrompt::new(tx).line("?").unwrap_err().kind,
            ErrorKind::Aborted
        );
    }
}
