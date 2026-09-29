//! Errors as the person at the terminal sees them: one line, saying what went wrong.

use std::fmt;

use crate::api::ApiError;

/// What kind of failure, for callers that need to tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The command was given something it cannot use.
    Usage,
    /// Wrong password, recovery key or token.
    Auth,
    /// No account is configured on this computer.
    NotSignedIn,
    /// An account is already configured on this computer.
    AlreadySignedIn,
    /// The keychain or key file could not be used.
    KeyStore,
    /// The server refused or could not be reached.
    Server,
    /// The person stopped the command.
    Aborted,
    /// Anything else: local files, unexpected responses.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
        }
    }

    pub fn usage(message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Usage, message)
    }

    pub fn other(message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Other, message)
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

fn wait(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds} seconds"),
        60..=119 => "1 minute".into(),
        _ => format!("{} minutes", seconds.div_ceil(60)),
    }
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        match &e {
            ApiError::Status {
                status: 429,
                retry_after,
                ..
            } => Error::new(
                ErrorKind::Server,
                format!(
                    "too many attempts; try again in {}",
                    wait(retry_after.unwrap_or(900))
                ),
            ),
            ApiError::Status { status: 401, .. } => Error::new(
                ErrorKind::Auth,
                "not signed in on the server; run `klenba login`",
            ),
            ApiError::Status { status: 403, .. } => Error::new(
                ErrorKind::Server,
                "this account is disabled; contact your server's admin",
            ),
            ApiError::Status { status: 507, .. } => {
                Error::new(ErrorKind::Server, "your storage quota is full")
            }
            ApiError::Status {
                body: Some(body), ..
            } => Error::new(ErrorKind::Server, body.message.clone()),
            ApiError::Status { status, .. } => Error::new(
                ErrorKind::Server,
                format!("the server returned an error ({status})"),
            ),
            ApiError::Transport(_) => Error::new(
                ErrorKind::Server,
                "cannot reach the server; check the address and your connection",
            ),
            ApiError::Decode(_) => Error::new(
                ErrorKind::Server,
                "the server sent a response klenba does not understand",
            ),
            ApiError::InsecureUrl(url) => Error::usage(format!(
                "this server needs HTTPS: {url} (plain HTTP is only allowed to localhost)"
            )),
            ApiError::InvalidUrl(url) => Error::usage(format!("not a server address: {url}")),
        }
    }
}

impl From<klenba_core::Error> for Error {
    fn from(e: klenba_core::Error) -> Self {
        match e {
            klenba_core::Error::Authentication => {
                Error::new(ErrorKind::Auth, "wrong password or recovery key")
            }
            klenba_core::Error::MistypedRecoveryKey(problem) => {
                Error::usage(format!("the recovery key was mistyped: {problem}"))
            }
            other => Error::other(format!("the account's keys could not be used: {other}")),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_read_naturally() {
        assert_eq!(wait(30), "30 seconds");
        assert_eq!(wait(60), "1 minute");
        assert_eq!(wait(840), "14 minutes");
        assert_eq!(wait(841), "15 minutes");
    }
}
