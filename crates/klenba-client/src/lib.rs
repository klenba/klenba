//! The klenba client: the protocol client, and the account and admin commands' logic.
//!
//! Everything here is a library, so the flows can be tested without a terminal or a
//! desktop keyring; the `klenba` binary only parses arguments and picks the real
//! terminal and keychain.

/// The package version and the commit this klenba was built from: `0.1.0 (8c57aad)`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("KLENBA_COMMIT"), ")");

pub mod account;
pub mod admin;
pub mod api;
pub mod config;
pub mod daemon;
pub mod error;
pub mod history;
pub mod keystore;
pub mod password;
pub mod prompt;
pub mod sync;
pub mod time;
pub mod tui;

pub use error::{Error, ErrorKind, Result};
