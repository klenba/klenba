//! A lapsed customer returns to their account (the `hosted-billing` spec: "A lapsed
//! customer can return to their account", D14). A cancelled subscription cannot be
//! reopened, and a new checkout would fail on the taken username, so the visitor proves
//! the account is theirs with a code sent to the address on file, and the checkout then
//! carries a token for that proof.
//!
//! This module is the proof: [`Returning::ask`] sends a code, [`Returning::check`] takes
//! the code back and gives the token, and [`Returning::holds`] and [`Returning::spend`]
//! are what the first payment's handler asks of the token. What the payment does to the
//! account is the lapse's.
//!
//! The page must answer [`Returning::ask`] the same way for every username, so what it
//! returns is for the log and never for the visitor.

use crate::http::is_username;
use crate::record::ReturnCode;
use crate::traits::{Codes, Error, Mailer, Result, Store};

/// Seconds in a minute.
const MINUTE: i64 = 60;

/// A code is this many characters, from [`ALPHABET`]: 40 bits, which 5 tries do not
/// threaten.
pub const CODE_LEN: usize = 8;

/// How long a code works.
pub const CODE_TTL: i64 = 15 * MINUTE;

/// How many tries a code allows, right or wrong; the last wrong one ends the code.
pub const MAX_TRIES: u32 = 5;

/// Requests are counted over this long.
pub const WINDOW: i64 = 60 * MINUTE;

/// Codes a username gets in a [`WINDOW`], so that its owner's mailbox is not flooded and
/// the tries are not renewed without end.
pub const MAX_CODES_PER_USERNAME: u32 = 3;

/// Codes one address gets in a [`WINDOW`], over all the usernames it holds.
pub const MAX_CODES_PER_ADDRESS: u32 = 5;

/// How long the token of a verified code works. The checkout can stay open for a while
/// and the first payment's event can come after it, so this is a day, not minutes.
pub const TOKEN_TTL: i64 = 24 * 60 * MINUTE;

/// Letters and digits that are not mistaken for one another: no `0`, `O`, `1` or `I`. 32
/// symbols, so a random byte masked to 5 bits picks one without bias.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Where randomness comes from; a test supplies its own.
pub trait Random {
    fn fill(&self, buf: &mut [u8]) -> Result<()>;
}

/// The system's randomness: the platform's, or the JavaScript host's in a Worker.
pub struct System;

impl Random for System {
    fn fill(&self, buf: &mut [u8]) -> Result<()> {
        getrandom::fill(buf).map_err(|e| Error(format!("no randomness: {e}")))
    }
}

/// What asking for a code did. For the log: the visitor is told the same in every case.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// A code was mailed to the address on the account.
    Sent,
    /// The username is not a lapsed, undeleted account, or is not a username at all.
    NotEligible,
    /// Too many requests for the username or the address lately.
    Limited,
    /// The account can be returned to, and the code could not be made or mailed.
    Failed(Error),
}

/// What entering a code did.
#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    /// The code was right: this token goes to the checkout.
    Verified(String),
    /// Wrong, expired, spent, or none was asked for. The page does not say which.
    Refused,
}

pub struct Returning<'a, C, S, M, R> {
    pub codes: &'a C,
    pub store: &'a S,
    pub mailer: &'a M,
    pub random: &'a R,
}

impl<C: Codes, S: Store, M: Mailer, R: Random> Returning<'_, C, S, M, R> {
    /// Mails a code to the address on `username`'s account if it is lapsed and not
    /// deleted, within the limits. `Err` only for a failure that does not depend on the
    /// account, so that a failure does not tell the visitor which accounts are lapsed.
    pub async fn ask(&self, username: &str, now: i64) -> Result<Asked> {
        if !is_username(username) {
            return Ok(Asked::NotEligible);
        }
        self.codes.forget(now - WINDOW, now - TOKEN_TTL).await?;

        // Every username is counted, unknown ones too, so the limit says nothing either.
        let user_key = format!("user:{username}");
        if self.codes.requests_since(&user_key, now - WINDOW).await? >= MAX_CODES_PER_USERNAME {
            return Ok(Asked::Limited);
        }
        self.codes.note_request(&user_key, now).await?;

        let Some(record) = self.store.live_by_username(username).await? else {
            return Ok(Asked::NotEligible);
        };
        if record.lapsed_at.is_none() {
            return Ok(Asked::NotEligible);
        }

        let address_key = format!("address:{}", record.email.to_lowercase());
        if self
            .codes
            .requests_since(&address_key, now - WINDOW)
            .await?
            >= MAX_CODES_PER_ADDRESS
        {
            return Ok(Asked::Limited);
        }
        self.codes.note_request(&address_key, now).await?;

        let code = match self.new_code() {
            Ok(code) => code,
            Err(e) => return Ok(Asked::Failed(e)),
        };
        let stored = ReturnCode {
            username: username.to_owned(),
            email: record.email.clone(),
            code: code.clone(),
            issued_at: now,
            tries: 0,
            token: None,
            verified_at: None,
        };
        if let Err(e) = self.codes.put(&stored).await {
            return Ok(Asked::Failed(e));
        }
        if let Err(e) = self
            .mailer
            .return_code(&record, &code, now + CODE_TTL)
            .await
        {
            // A code nobody received is not kept: it would only be guessed at.
            let _ = self.codes.remove(username).await;
            return Ok(Asked::Failed(e));
        }
        Ok(Asked::Sent)
    }

    /// Takes the code back. The try is counted before the code is read, so that tries
    /// made together cannot exceed [`MAX_TRIES`].
    pub async fn check(&self, username: &str, entered: &str, now: i64) -> Result<Checked> {
        if !is_username(username) {
            return Ok(Checked::Refused);
        }
        let Some(stored) = self.codes.count_try(username).await? else {
            return Ok(Checked::Refused);
        };
        if stored.token.is_some() || stored.tries > MAX_TRIES {
            return Ok(Checked::Refused);
        }
        if now - stored.issued_at > CODE_TTL {
            self.codes.remove(username).await?;
            return Ok(Checked::Refused);
        }
        if !same(&normalise(entered), &stored.code) {
            if stored.tries >= MAX_TRIES {
                self.codes.remove(username).await?;
            }
            return Ok(Checked::Refused);
        }

        // The account may have been returned to, or deleted, since the code was sent.
        let lapsed = self
            .store
            .live_by_username(username)
            .await?
            .is_some_and(|r| r.lapsed_at.is_some());
        if !lapsed {
            self.codes.remove(username).await?;
            return Ok(Checked::Refused);
        }
        let token = self.token()?;
        self.codes
            .put(&ReturnCode {
                token: Some(token.clone()),
                verified_at: Some(now),
                ..stored
            })
            .await?;
        Ok(Checked::Verified(token))
    }

    /// Whether `token` is the one a code was verified with for `username`, within
    /// [`TOKEN_TTL`]. It does not use the token up: the payment's handler spends it
    /// ([`Returning::spend`]) once the account is attached, so that an event that fails
    /// half way can be handled again.
    pub async fn holds(&self, username: &str, token: &str, now: i64) -> Result<bool> {
        let Some(stored) = self.codes.get(username).await? else {
            return Ok(false);
        };
        let (Some(held), Some(at)) = (stored.token.as_deref(), stored.verified_at) else {
            return Ok(false);
        };
        Ok(same(held, token) && now - at <= TOKEN_TTL)
    }

    /// Uses the username's token up.
    pub async fn spend(&self, username: &str) -> Result<()> {
        self.codes.remove(username).await
    }

    fn new_code(&self) -> Result<String> {
        self.symbols(CODE_LEN)
    }

    /// 26 symbols: 130 bits.
    fn token(&self) -> Result<String> {
        self.symbols(26)
    }

    fn symbols(&self, count: usize) -> Result<String> {
        random_symbols(self.random, count)
    }
}

/// `count` symbols of [`ALPHABET`], drawn without bias: 5 bits each. Codes and tokens are made
/// with it.
pub fn random_symbols<R: Random>(random: &R, count: usize) -> Result<String> {
    let mut bytes = vec![0u8; count];
    random.fill(&mut bytes)?;
    Ok(bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(b & 0x1f)]))
        .collect())
}

/// What a person types: any case, with spaces or hyphens between the groups.
fn normalise(entered: &str) -> String {
    entered
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Equal, in time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut difference = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        difference |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    difference == 0
}

#[cfg(test)]
mod tests;
