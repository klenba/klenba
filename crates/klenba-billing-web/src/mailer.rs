//! Sends the emails (task 5.3) through Cloudflare Email Service's `send_email` binding, so
//! there is no further vendor or secret (D9). The words are `klenba-billing::mail`'s; this
//! only hands them over.
//!
//! Without the binding or `MAIL_FROM` it sends nothing and fails, which Paddle answers by
//! retrying the event until a sender is set up. A failure keeps Cloudflare's error code
//! and nothing else: the message of the error may hold the address it was sent to, and a
//! log never holds an address, a code or a link.

use klenba_billing::mail::{self, Message};
use klenba_billing::{Error, Mailer, Result, Subscription};
use worker::js_sys::{self, Reflect};
use worker::{EmailAddress, Env, SendEmail, SendEmailBuilder, wasm_bindgen::JsValue};

/// The name a customer sees beside the sender's address.
const SENDER_NAME: &str = "klenba";

pub struct EmailMailer {
    sender: Option<Sender>,
}

struct Sender {
    binding: SendEmail,
    /// The address mail comes from: on a domain onboarded to Email Service.
    from: String,
}

impl EmailMailer {
    pub fn from_env(env: &Env) -> EmailMailer {
        let from = env.var("MAIL_FROM").ok().map(|v| v.to_string());
        let binding = env.send_email("EMAIL").ok();
        EmailMailer {
            sender: binding
                .zip(from)
                .filter(|(_, from)| !from.is_empty())
                .map(|(binding, from)| Sender { binding, from }),
        }
    }

    async fn send(&self, message: &Message) -> Result<()> {
        let Some(sender) = &self.sender else {
            return Err(Error("no mail sender is set up".into()));
        };
        let from = EmailAddress::new(SENDER_NAME, &sender.from);
        // Replies go to a mailbox a person reads, not to the address mail comes from.
        let built = SendEmailBuilder::builder_with_email_address_and_str(
            &from,
            &message.to,
            &message.subject,
        )
        .text(&message.body)
        .reply_to(mail::SUPPORT)
        .build();
        match sender.binding.send_with_builder(&built).await {
            Ok(_) => Ok(()),
            Err(e) => Err(Error(format!("sending mail failed: {}", code_of(&e)))),
        }
    }
}

/// Cloudflare's error code, such as `E_RECIPIENT_SUPPRESSED`.
fn code_of(error: &js_sys::Error) -> String {
    Reflect::get(error, &JsValue::from_str("code"))
        .ok()
        .and_then(|code| code.as_string())
        .filter(|code| code.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .unwrap_or_else(|| "unknown".into())
}

impl Mailer for EmailMailer {
    async fn lapse_began(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.send(&mail::lapse_message(to, deletes_on)).await
    }

    async fn final_warning(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.send(&mail::final_warning_message(to, deletes_on))
            .await
    }

    async fn return_code(&self, to: &Subscription, code: &str, _expires_at: i64) -> Result<()> {
        self.send(&mail::return_code_message(to, code)).await
    }

    async fn invite(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        self.send(&mail::invite_message(
            &to.email,
            &to.username,
            code,
            expires_at,
        ))
        .await
    }

    async fn name_taken(&self, to: &str, token: &str) -> Result<()> {
        self.send(&mail::name_taken_message(to, token)).await
    }
}
