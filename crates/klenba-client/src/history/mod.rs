//! `klenba history` and `klenba restore`: earlier versions, deleted files, and a folder
//! as it was at a point in time.
//!
//! ```text
//! revision feed -> fetch -> this computer's copy of the history -> answers by path
//! ```
//!
//! The server stores every revision but cannot read names, so every question by path is
//! answered here, from the decrypted copy.

pub mod browse;
pub mod fetch;
pub mod index;
pub mod model;
pub mod plan;
pub mod run;
pub mod show;
pub mod timeline;
pub mod tree;
pub mod versions;
