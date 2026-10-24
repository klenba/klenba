//! Talking to the person running a command.
//!
//! Flows only ever use [`Prompt`], so they can run against a terminal, a script feeding
//! standard input, or a test.

use std::io::{BufRead, Write};

use zeroize::Zeroizing;

use crate::error::{Error, ErrorKind, Result};

pub trait Prompt {
    /// Asks for something that must not be shown (a password).
    fn secret(&mut self, label: &str) -> Result<Zeroizing<String>>;
    /// Asks for a line of text.
    fn line(&mut self, label: &str) -> Result<String>;
    /// Tells the person something.
    fn say(&mut self, text: &str);
    /// Whether a person is at a terminal (rather than a script feeding input).
    fn interactive(&self) -> bool;
    /// Whether to write a sync's progress line to standard error: for a person watching
    /// the terminal, not for a screen that draws on it itself.
    fn shows_progress(&self) -> bool {
        self.interactive()
    }
}

fn aborted() -> Error {
    Error::new(
        ErrorKind::Aborted,
        "stopped before finishing; nothing was changed",
    )
}

/// Standard input and output. At a terminal, secrets are read without echo. When
/// standard input is not a terminal, every prompt reads the next line of it instead.
pub struct TerminalPrompt {
    interactive: bool,
}

impl TerminalPrompt {
    pub fn new() -> TerminalPrompt {
        TerminalPrompt {
            interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
        }
    }

    fn read_line(&mut self) -> Result<Zeroizing<String>> {
        let mut line = Zeroizing::new(String::new());
        let read = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|_| aborted())?;
        if read == 0 {
            return Err(aborted());
        }
        let trimmed = line.trim_end_matches(['\n', '\r']).len();
        line.truncate(trimmed);
        Ok(line)
    }

    fn show_label(&self, label: &str) {
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "{label}");
        let _ = out.flush();
    }
}

impl Default for TerminalPrompt {
    fn default() -> Self {
        TerminalPrompt::new()
    }
}

impl Prompt for TerminalPrompt {
    fn secret(&mut self, label: &str) -> Result<Zeroizing<String>> {
        if self.interactive {
            rpassword::prompt_password(label)
                .map(Zeroizing::new)
                .map_err(|_| aborted())
        } else {
            self.show_label(label);
            let line = self.read_line()?;
            println!();
            Ok(line)
        }
    }

    fn line(&mut self, label: &str) -> Result<String> {
        self.show_label(label);
        let line = self.read_line()?;
        if !self.interactive {
            println!();
        }
        Ok(line.to_string())
    }

    fn say(&mut self, text: &str) {
        println!("{text}");
    }

    fn interactive(&self) -> bool {
        self.interactive
    }
}

/// For tests: answers come from a function that sees each question and everything said
/// so far, and returns `None` to stop, as a person might.
pub struct ScriptedPrompt<F: FnMut(&str, &[String]) -> Option<String>> {
    answer: F,
    pub said: Vec<String>,
    pub asked: Vec<String>,
    /// The labels of what was asked without being shown, as a password is.
    pub hidden: Vec<String>,
    at_terminal: bool,
}

impl<F: FnMut(&str, &[String]) -> Option<String>> ScriptedPrompt<F> {
    pub fn new(answer: F) -> Self {
        ScriptedPrompt {
            answer,
            said: Vec::new(),
            asked: Vec::new(),
            hidden: Vec::new(),
            at_terminal: false,
        }
    }

    /// The same, behaving as a person at a terminal.
    pub fn at_terminal(mut self) -> Self {
        self.at_terminal = true;
        self
    }

    fn ask(&mut self, label: &str) -> Result<String> {
        self.asked.push(label.to_owned());
        (self.answer)(label, &self.said).ok_or_else(aborted)
    }

    /// Everything said, as one string.
    pub fn transcript(&self) -> String {
        self.said.join("\n")
    }
}

impl<F: FnMut(&str, &[String]) -> Option<String>> Prompt for ScriptedPrompt<F> {
    fn secret(&mut self, label: &str) -> Result<Zeroizing<String>> {
        self.hidden.push(label.to_owned());
        self.ask(label).map(Zeroizing::new)
    }

    fn line(&mut self, label: &str) -> Result<String> {
        self.ask(label)
    }

    fn say(&mut self, text: &str) {
        self.said.push(text.to_owned());
    }

    fn interactive(&self) -> bool {
        self.at_terminal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_answers_and_stopping() {
        let mut answers = vec!["hunter2".to_string(), "bob".to_string()].into_iter();
        let mut prompt = ScriptedPrompt::new(move |_, _| answers.next());
        prompt.say("hello");
        assert_eq!(prompt.secret("Password: ").unwrap().as_str(), "hunter2");
        assert_eq!(prompt.line("Name: ").unwrap(), "bob");
        let err = prompt.line("More: ").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Aborted);
        assert_eq!(prompt.asked, vec!["Password: ", "Name: ", "More: "]);
        assert_eq!(prompt.transcript(), "hello");
        assert!(!prompt.interactive());
    }

    #[test]
    fn answers_can_depend_on_what_was_said() {
        let mut prompt = ScriptedPrompt::new(|label, said| {
            let last = said.last()?;
            Some(format!("{label}{last}"))
        });
        prompt.say("seven");
        assert_eq!(prompt.line("word ").unwrap(), "word seven");
    }
}
