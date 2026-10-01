//! The klenba client: the protocol client, and the account and admin commands' logic.
//!
//! Everything here is a library, so the flows can be tested without a terminal or a
//! desktop keyring; the `klenba` binary only parses arguments and picks the real
//! terminal and keychain.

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

pub use error::{Error, ErrorKind, Result};
