//! The daemon's state, as `klenba status` shows it. The daemon writes `status.json` in the
//! data directory on every change of state; whether a daemon is running comes from its
//! lock, so a file left by a daemon that died is not mistaken for a running one.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::error::{Error, Result};
use crate::sync::skipped::{self, NotSynced};
use crate::time::format_time;

pub const STATUS_FILE: &str = "status.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonState {
    Idle,
    Syncing,
    /// Waiting for a person: too many deletions, or a folder that is not there.
    Paused,
    /// The server or the keychain cannot be reached; retrying.
    Offline,
    /// Signed out: the daemon has stopped.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub state: DaemonState,
    /// Unix seconds.
    pub since: i64,
    /// Why it is paused, offline or stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When a cycle last completed, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success: Option<i64>,
    /// What the last cycle left out, each with why. A file from an older daemon has
    /// `skipped` instead, as lines, which isn't read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_synced: Vec<NotSynced>,
    /// Anything else worth knowing, such as watching falling back to regular scans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The commit the daemon was built from. None from a daemon older than this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

pub fn status_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(STATUS_FILE)
}

/// Writes the status so that a reader never sees half of it.
pub fn write(paths: &Paths, status: &DaemonStatus) -> Result<()> {
    let path = status_path(paths);
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(status).expect("plain data serializes");
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| Error::other(format!("cannot write {}: {e}", path.display())))
}

pub fn read(paths: &Paths) -> Option<DaemonStatus> {
    let bytes = std::fs::read(status_path(paths)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The "Background sync" lines of `klenba status`, given whether a daemon is running, what
/// it last wrote, and this klenba's commit (`ours`), to note a daemon running another.
/// What the last cycle left out is one line per reason, or with `every_skipped` one line
/// per item.
pub fn describe(
    running: bool,
    status: Option<&DaemonStatus>,
    ours: &str,
    every_skipped: bool,
) -> Vec<String> {
    let when = |t: i64| format_time(t);
    let last = |s: &DaemonStatus| match s.last_success {
        Some(t) => format!("last synced {}", when(t)),
        None => "not synced yet".to_owned(),
    };
    let reason = |s: &DaemonStatus| s.reason.clone().unwrap_or_else(|| "no reason given".into());
    let mut lines = Vec::new();
    match (running, status) {
        (true, Some(s)) => {
            lines.push(match s.state {
                DaemonState::Idle => format!("Background sync: idle, {}", last(s)),
                DaemonState::Syncing => format!("Background sync: syncing, {}", last(s)),
                DaemonState::Paused => {
                    format!("Background sync: paused since {}: {}", when(s.since), reason(s))
                }
                DaemonState::Offline => format!(
                    "Background sync: offline since {}, retrying: {}",
                    when(s.since),
                    reason(s)
                ),
                DaemonState::Stopped => {
                    format!("Background sync: stopping: {}", reason(s))
                }
            });
            if every_skipped {
                lines.extend(s.not_synced.iter().map(|item| format!("  {}", item.line())));
            } else {
                let summary = skipped::summarize(&s.not_synced);
                lines.extend(summary.iter().map(|line| format!("  {line}")));
                if summary.len() < s.not_synced.len() {
                    lines.push("  `klenba status --skipped` lists every one".into());
                }
            }
            lines.extend(s.notes.iter().map(|note| format!("  {note}")));
            let restart = "`klenba start` restarts it on this one";
            match s.version.as_deref() {
                Some(theirs) if theirs == ours => {}
                Some(theirs) => lines.push(format!(
                    "  the background sync runs klenba {theirs}, not this one ({ours}); {restart}"
                )),
                None => lines.push(format!(
                    "  the background sync runs an older klenba that doesn't say which; {restart}"
                )),
            }
        }
        (true, None) => lines.push("Background sync: starting".into()),
        (false, Some(s)) if s.state == DaemonState::Stopped => {
            lines.push(format!("Background sync: stopped since {}: {}", when(s.since), reason(s)));
        }
        (false, _) => lines.push(
            "Background sync: not running; `klenba start` keeps this computer in sync in the background"
                .into(),
        ),
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_800_000_000;
    /// This klenba's commit, and the daemon's unless a test says otherwise.
    const OURS: &str = "8c57aad";

    fn status(state: DaemonState, reason: Option<&str>) -> DaemonStatus {
        DaemonStatus {
            state,
            since: T,
            reason: reason.map(str::to_owned),
            last_success: Some(T - 60),
            not_synced: Vec::new(),
            notes: Vec::new(),
            version: Some(OURS.into()),
        }
    }

    #[test]
    fn written_and_read_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            config_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        assert_eq!(read(&paths), None);
        let mut s = status(DaemonState::Paused, Some("would delete 40 files"));
        s.not_synced = vec![NotSynced::new(
            "what?.txt",
            "not synced, the name contains '?'",
        )];
        write(&paths, &s).unwrap();
        assert_eq!(read(&paths), Some(s));
        assert!(!status_path(&paths).with_extension("json.tmp").exists());
    }

    #[test]
    fn what_klenba_status_says() {
        let idle = status(DaemonState::Idle, None);
        assert_eq!(
            describe(true, Some(&idle), OURS, false),
            vec![format!(
                "Background sync: idle, last synced {}",
                format_time(T - 60)
            )]
        );

        let mut paused = status(
            DaemonState::Paused,
            Some(
                "this sync would delete 40 files and folders; run `klenba sync --allow-deletes` to go ahead",
            ),
        );
        paused.not_synced = vec![NotSynced::new(
            "what?.txt",
            "not synced, the name contains '?'",
        )];
        let lines = describe(true, Some(&paused), OURS, false);
        assert!(lines[0].starts_with(&format!("Background sync: paused since {}", format_time(T))));
        assert!(lines[0].contains("klenba sync --allow-deletes"));
        assert_eq!(lines[1], "  what?.txt: not synced, the name contains '?'");

        let offline = status(DaemonState::Offline, Some("cannot reach the server"));
        assert!(describe(true, Some(&offline), OURS, false)[0].contains("offline since"));

        // A daemon that stopped because the computer was signed out says so afterwards.
        let stopped = status(DaemonState::Stopped, Some("this computer was signed out"));
        assert!(describe(false, Some(&stopped), OURS, false)[0].contains("stopped since"));

        // Not running: a file left by a daemon that died is ignored.
        for leftover in [None, Some(&idle), Some(&paused)] {
            let lines = describe(false, leftover, OURS, false);
            assert_eq!(lines.len(), 1);
            assert!(
                lines[0].contains("not running") && lines[0].contains("klenba start"),
                "{lines:?}"
            );
        }
    }

    #[test]
    fn a_background_sync_running_another_klenba_is_named() {
        let mut idle = status(DaemonState::Idle, None);
        idle.version = Some("1111111".into());
        let lines = describe(true, Some(&idle), OURS, false);
        assert_eq!(
            lines[1],
            "  the background sync runs klenba 1111111, not this one (8c57aad); \
             `klenba start` restarts it on this one"
        );

        // A daemon from before versions were recorded.
        idle.version = None;
        let lines = describe(true, Some(&idle), OURS, false);
        assert_eq!(
            lines[1],
            "  the background sync runs an older klenba that doesn't say which; \
             `klenba start` restarts it on this one"
        );

        // Not running: nothing to restart, so nothing about versions.
        assert_eq!(describe(false, Some(&idle), OURS, false).len(), 1);
    }

    #[test]
    fn many_skipped_for_one_reason_are_one_line() {
        let link = "not synced, symbolic links are not synced";
        let mut idle = status(DaemonState::Idle, None);
        idle.not_synced = (0..3572)
            .map(|i| NotSynced::new(format!("Code/link{i}"), link))
            .collect();
        let lines = describe(true, Some(&idle), OURS, false);
        assert_eq!(
            lines[1..],
            [
                format!("  {link}: 3572 items, such as Code/link0"),
                "  `klenba status --skipped` lists every one".to_owned(),
            ]
        );
        let every = describe(true, Some(&idle), OURS, true);
        assert_eq!(every.len(), 1 + 3572);
        assert_eq!(every[3572], format!("  Code/link3571: {link}"));
    }

    #[test]
    fn a_status_from_an_older_daemon_reads() {
        let old: DaemonStatus =
            serde_json::from_str(r#"{"state":"idle","since":1800000000}"#).unwrap();
        assert_eq!(old.version, None);
    }
}
