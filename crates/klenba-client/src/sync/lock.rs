//! Which process may sync: advisory locks in the data directory. The kernel releases them
//! when their holder exits, however it exits, so a crash never leaves a stale lock.
//!
//! - `daemon.lock` is held by a daemon for as long as it runs: a second daemon for the
//!   same account refuses to start, and `klenba status` can tell whether one is running.
//! - `sync.lock` is held for one sync run, by the daemon or by `klenba sync`, so two runs
//!   never apply at the same time.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::Paths;
use crate::error::{Error, Result};

pub const DAEMON_LOCK: &str = "daemon.lock";
pub const SYNC_LOCK: &str = "sync.lock";

/// A lock held until dropped.
#[derive(Debug)]
pub struct Held {
    _file: File,
}

fn open(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::other(format!("cannot create {}: {e}", dir.display())))?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| Error::other(format!("cannot open {}: {e}", path.display())))
}

fn try_take(path: &Path) -> Result<Option<Held>> {
    let file = open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Held { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(Error::other(format!("cannot lock {}: {e}", path.display())))
        }
    }
}

pub fn daemon_lock_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(DAEMON_LOCK)
}

pub fn sync_lock_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(SYNC_LOCK)
}

/// Takes the daemon lock, or `None` if a daemon already holds it.
pub fn take_daemon_lock(paths: &Paths) -> Result<Option<Held>> {
    try_take(&daemon_lock_path(paths))
}

/// Whether a daemon is running for this account on this computer.
pub fn daemon_running(paths: &Paths) -> bool {
    let path = daemon_lock_path(paths);
    path.exists() && matches!(try_take(&path), Ok(None))
}

/// Takes the sync lock, waiting for a run in progress to finish. `waiting` is called
/// once if the wait lasts more than a second.
pub async fn take_sync_lock(paths: &Paths, waiting: &mut (dyn FnMut() + Send)) -> Result<Held> {
    let path = sync_lock_path(paths);
    let started = Instant::now();
    let mut told = false;
    loop {
        if let Some(held) = try_take(&path)? {
            return Ok(held);
        }
        if !told && started.elapsed() >= Duration::from_secs(1) {
            waiting();
            told = true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &Path) -> Paths {
        Paths {
            config_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
        }
    }

    /// The daemon lock, taken within a few seconds. The kernel releases it as soon as its
    /// holder closes it, but on the macOS runner it has still looked held just after,
    /// while other tests ran: a lock there belongs to the open file, which a child process
    /// another test forks shares until it starts its program. That holds for the probe
    /// `daemon_running` takes too, so the take itself is tried again, not only the check.
    fn taken_soon(paths: &Paths) -> Option<Held> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(held) = take_daemon_lock(paths).unwrap() {
                return Some(held);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn one_daemon_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        assert!(!daemon_running(&paths));
        let first = take_daemon_lock(&paths).unwrap().expect("free");
        assert!(daemon_running(&paths));
        assert!(
            take_daemon_lock(&paths).unwrap().is_none(),
            "a second daemon is refused"
        );
        drop(first);
        assert!(taken_soon(&paths).is_some(), "free once the daemon is gone");
    }

    #[tokio::test]
    async fn a_sync_waits_for_the_run_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let running = take_sync_lock(&paths, &mut || {}).await.unwrap();
        let started = Instant::now();
        let mut said = false;
        let mut tell = || said = true;
        let waiting = take_sync_lock(&paths, &mut tell);
        let finishing = async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            drop(running);
        };
        let (held, ()) = tokio::join!(waiting, finishing);
        held.unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(1500),
            "waited for the run in progress"
        );
        assert!(said, "said it was waiting, after a second");
    }
}
