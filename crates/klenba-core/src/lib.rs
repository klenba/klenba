//! klenba's shared format: everything the client and server must agree on.
//!
//! This crate does no I/O. It takes bytes and keys and returns bytes and types.
//! The normative description of every client format here lives in `docs/format.md`;
//! the servers' backup format is described in [`backup::format`].

#![forbid(unsafe_code)]

pub mod backup;
mod cbor;
pub mod chunking;
pub mod envelope;
mod error;
mod ids;
pub mod keys;
pub mod labels;
pub mod metadata;
pub mod naming;
mod random;
mod secret;
pub mod size;
pub mod types;

#[cfg(test)]
mod mutation;
#[cfg(test)]
mod vectors;

pub use error::{Error, RecoveryKeyProblem};
pub use ids::{ChunkId, EntryId, KeyId, NameTag, NamespaceId, UserId};
