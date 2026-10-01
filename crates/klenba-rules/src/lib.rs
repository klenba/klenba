//! The klenba server's rules, without the server: the storage traits and their row types,
//! blob names and the blob store trait, the errors the API returns, the namespace service,
//! the accounts service and the owner's admin rules.
//!
//! Nothing here does I/O of its own. Storage, chunk bytes and waiting arrive through
//! traits, so the same rules run on the home server (SQLite, a disk or an S3 bucket) and
//! on Cloudflare (a Durable Object's SQLite, R2). That is also why this crate must keep
//! building for `wasm32-unknown-unknown`, which CI checks: a dependency that needs a
//! machine (files, sockets, a tokio runtime, a database driver) belongs in the server.

pub mod accounts;
pub mod admin;
pub mod blob;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod error;
pub mod memory;
pub mod namespace;
pub mod notify;
pub mod store;
pub mod throttle;
