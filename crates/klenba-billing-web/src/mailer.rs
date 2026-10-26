//! Where the emails go until a sender exists (task 5.3). It is a stand-in and says so: in
//! `MAIL_MODE=log` it writes each message, code and all, to the Worker's log, so that a
//! sandbox purchase can be followed with `wrangler tail`. Anywhere else it sends nothing
//! and fails, which Paddle answers by retrying the event until a sender is set up.
//!
//! It never runs against Paddle's live API: a log that holds invite codes is for a test.

use klenba_billing::mail::{self, Message};
use klenba_billing::{Error, Mailer, Result, Subscription};
use worker::{Env, console_log};

/// Paddle's live API: the one address the log mode refuses.
const LIVE_PADDLE: &str = "https://api.paddle.com";

pub struct LogMailer {
    enabled: bool,
}

impl LogMailer {
    pub fn from_env(env: &Env) -> LogMailer {
        let var = |name: &str| env.var(name).ok().map(|v| v.to_string());
        let wants_log = var("MAIL_MODE").as_deref() == Some("log");
        let live = var("PADDLE_API_URL").is_some_and(|u| u.trim_end_matches('/') == LIVE_PADDLE);
        LogMailer {
            enabled: wants_log && !live,
        }
    }

    fn send(&self, message: &Message) -> Result<()> {
        if !self.enabled {
            return Err(Error("no mail sender is set up yet".into()));
        }
        console_log!("{}", render(message));
        Ok(())
    }
}

/// What the log shows of a message: the stand-in's marker, the address, the subject and the
/// body.
pub fn render(message: &Message) -> String {
    format!(
        "mail (logged, not sent) to {} | {}\n{}",
        message.to, message.subject, message.body
    )
}

impl Mailer for LogMailer {
    async fn lapse_began(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.send(&mail::lapse_message(to, deletes_on))
    }

    async fn final_warning(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.send(&mail::final_warning_message(to, deletes_on))
    }

    async fn return_code(&self, to: &Subscription, code: &str, _expires_at: i64) -> Result<()> {
        self.send(&mail::return_code_message(to, code))
    }

    async fn invite(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        self.send(&mail::invite_message(
            &to.email,
            &to.username,
            code,
            expires_at,
        ))
    }

    async fn name_taken(&self, to: &str, token: &str) -> Result<()> {
        self.send(&mail::name_taken_message(to, token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_says_the_mail_was_not_sent() {
        let text = render(&mail::name_taken_message("ana@example.com", "TOKEN"));
        assert!(text.starts_with("mail (logged, not sent) to ana@example.com | "));
        assert!(text.contains("#TOKEN"));
    }
}
