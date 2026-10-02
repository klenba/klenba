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
    /// The server could not be reached, failed, or asked for a pause: worth trying
    /// again later (see [`Error::retry_after`]).
    Unreachable,
    /// A sync stopped before deleting many entries, with nobody there to confirm it.
    NeedsConfirmation,
    /// The synced folder is missing, unreadable, not the one synced before, or holds
    /// something an earlier run left that a person has to put back.
    Folder,
    /// Anything else: local files, unexpected responses.
    Other,
}

impl ErrorKind {
    /// What `klenba` exits with after an error of this kind, so a script can tell them
    /// apart (`docs/client.md`). 2 is also what a command line that does not parse gets.
    pub fn exit_code(self) -> u8 {
        match self {
            ErrorKind::Other => 1,
            ErrorKind::Usage => 2,
            ErrorKind::Auth => 3,
            ErrorKind::NotSignedIn => 4,
            ErrorKind::AlreadySignedIn => 5,
            ErrorKind::KeyStore => 6,
            ErrorKind::Server => 7,
            ErrorKind::Unreachable => 8,
            ErrorKind::NeedsConfirmation => 9,
            ErrorKind::Folder => 10,
            ErrorKind::Aborted => 11,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    message: String,
    retry_after: Option<u64>,
    /// The connection failed with "no route to host".
    host_unreachable: bool,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
            retry_after: None,
            host_unreachable: false,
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

    /// Whether connecting failed with "no route to host", which on macOS can mean the
    /// system is blocking local network access.
    pub fn host_unreachable(&self) -> bool {
        self.host_unreachable
    }

    /// Seconds the server asked to wait before trying again, if it did.
    pub fn retry_after(&self) -> Option<u64> {
        self.retry_after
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
            } => Error {
                retry_after: *retry_after,
                ..Error::new(
                    ErrorKind::Unreachable,
                    format!(
                        "too many attempts; try again in {}",
                        wait(retry_after.unwrap_or(900))
                    ),
                )
            },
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
            ApiError::Status { status, body, .. } if (500..=599).contains(status) => Error::new(
                ErrorKind::Unreachable,
                match body {
                    Some(body) => body.message.clone(),
                    None => format!("the server returned an error ({status})"),
                },
            ),
            ApiError::Status {
                body: Some(body), ..
            } => Error::new(ErrorKind::Server, body.message.clone()),
            ApiError::Status { status, .. } => Error::new(
                ErrorKind::Server,
                format!("the server returned an error ({status})"),
            ),
            ApiError::Transport(e) => Error {
                host_unreachable: caused_by_unreachable_host(e),
                ..Error::new(
                    ErrorKind::Unreachable,
                    "cannot reach the server; check the address and your connection",
                )
            },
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

/// Whether "no route to host" is somewhere in an error's chain of causes.
pub fn caused_by_unreachable_host(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(e) = current {
        if e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::HostUnreachable)
        {
            return true;
        }
        current = e.source();
    }
    false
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
    fn every_kind_has_its_own_exit_code() {
        let kinds = [
            ErrorKind::Usage,
            ErrorKind::Auth,
            ErrorKind::NotSignedIn,
            ErrorKind::AlreadySignedIn,
            ErrorKind::KeyStore,
            ErrorKind::Server,
            ErrorKind::Aborted,
            ErrorKind::Unreachable,
            ErrorKind::NeedsConfirmation,
            ErrorKind::Folder,
            ErrorKind::Other,
        ];
        let mut codes: Vec<u8> = kinds.iter().map(|k| k.exit_code()).collect();
        codes.sort();
        assert_eq!(codes, (1..=11).collect::<Vec<u8>>());
        let doc = include_str!("../../../docs/client.md");
        for kind in kinds {
            let row = format!("| {} |", kind.exit_code());
            assert!(doc.contains(&row), "docs/client.md lacks {row}");
        }
    }

    #[test]
    fn failures_worth_retrying_are_unreachable() {
        let status = |status, retry_after| ApiError::Status {
            status,
            body: None,
            retry_after,
        };
        let throttled = Error::from(status(429, Some(12)));
        assert_eq!(
            (throttled.kind, throttled.retry_after()),
            (ErrorKind::Unreachable, Some(12))
        );
        assert_eq!(
            throttled.to_string(),
            "too many attempts; try again in 12 seconds"
        );
        assert_eq!(Error::from(status(503, None)).kind, ErrorKind::Unreachable);
        assert_eq!(Error::from(status(500, None)).kind, ErrorKind::Unreachable);
        assert_eq!(
            Error::from(status(507, None)).kind,
            ErrorKind::Server,
            "a full quota needs a person"
        );
        assert_eq!(Error::from(status(401, None)).kind, ErrorKind::Auth);
        assert_eq!(Error::from(status(404, None)).kind, ErrorKind::Server);
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_is_unreachable() {
        let client = crate::api::Client::new("http://127.0.0.1:9").unwrap();
        let error = Error::from(client.health().await.unwrap_err());
        assert_eq!(error.kind, ErrorKind::Unreachable);
        assert_eq!(error.retry_after(), None);
    }

    #[test]
    fn no_route_to_host_is_found_among_the_causes() {
        #[derive(Debug)]
        struct Wrapper(std::io::Error);
        impl std::fmt::Display for Wrapper {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("connecting failed")
            }
        }
        impl std::error::Error for Wrapper {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let blocked = Wrapper(std::io::Error::from(std::io::ErrorKind::HostUnreachable));
        assert!(caused_by_unreachable_host(&blocked));
        let refused = Wrapper(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        assert!(!caused_by_unreachable_host(&refused));
    }

    #[test]
    fn waits_read_naturally() {
        assert_eq!(wait(30), "30 seconds");
        assert_eq!(wait(60), "1 minute");
        assert_eq!(wait(840), "14 minutes");
        assert_eq!(wait(841), "15 minutes");
    }
}
