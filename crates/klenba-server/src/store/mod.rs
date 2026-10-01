//! Storage: the traits, rows and contracts from [`klenba_rules::store`], and the SQLite
//! backend this server keeps them in.

pub use klenba_rules::store::*;

pub mod sqlite;

#[cfg(test)]
mod conformance;

pub use sqlite::{SqliteStore, SqliteTx};
