//! The home server's backup names (`klenba_core::backup::name`), stored as
//! `<name>.klenba-backup`.

pub use klenba_core::backup::name::{for_time, time_of};

/// What the home server's backups end with.
pub const EXTENSION: &str = klenba_core::backup::name::SERVER_EXTENSION;

/// The backup name in a file name `<name>.klenba-backup`, if it is one: the Worker's
/// backups, and anything else, are not.
pub fn from_file(file: &str) -> Option<&str> {
    klenba_core::backup::name::from_file(file, EXTENSION)
}
