//! When the daemon runs a cycle, and what state it is in. Pure: the driver feeds it what
//! happened (a change in the folder, a commit on the server, the clock, a cycle's result)
//! and asks when to run the next cycle. Every timing rule lives here, tested with a fake
//! clock.

use std::time::{Duration, Instant, SystemTime};

use crate::error::{Error, ErrorKind};
use crate::sync::status::DaemonState;

/// The daemon's timings. Constants in one place, tuned after real use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// A cycle starts once the folder has been quiet this long...
    pub quiet: Duration,
    /// ...or this long after the first change, whichever comes first.
    pub max_wait: Duration,
    /// A full cycle this long after the last one, in case a change went unnoticed.
    pub safety: Duration,
    /// The same when the folder cannot be watched.
    pub poll: Duration,
    /// How often a missing folder is checked for.
    pub folder_recheck: Duration,
    pub backoff_first: Duration,
    pub backoff_max: Duration,
    /// Wall-clock time running ahead of the monotonic clock by this much means the
    /// computer slept.
    pub wake_jump: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            quiet: Duration::from_secs(2),
            max_wait: Duration::from_secs(30),
            safety: Duration::from_secs(600),
            poll: Duration::from_secs(60),
            folder_recheck: Duration::from_secs(30),
            backoff_first: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            wake_jump: Duration::from_secs(60),
        }
    }
}

/// Why a cycle could not go ahead, as the daemon acts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The deletion guard stopped it: wait for a person.
    NeedsConfirmation(String),
    /// The folder is missing, unreadable or not the one synced before: wait for it.
    Folder(String),
    /// The server or the keychain cannot be reached, or something else went wrong: retry.
    Offline {
        reason: String,
        retry_after: Option<Duration>,
    },
    /// This computer was signed out: stop.
    SignedOut(String),
}

impl Failure {
    pub fn of(error: &Error) -> Failure {
        let reason = error.to_string();
        match error.kind {
            ErrorKind::NeedsConfirmation => Failure::NeedsConfirmation(reason),
            ErrorKind::Folder => Failure::Folder(reason),
            ErrorKind::Auth | ErrorKind::NotSignedIn => Failure::SignedOut(
                "this computer was signed out; sign in again and run `klenba start`".into(),
            ),
            ErrorKind::KeyStore => Failure::Offline {
                reason: format!("waiting for the keychain: {reason}"),
                retry_after: None,
            },
            _ => Failure::Offline {
                reason,
                retry_after: error.retry_after().map(Duration::from_secs),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Idle,
    Paused(String),
    Offline { reason: String, attempts: u32 },
    Stopped(String),
}

#[derive(Debug)]
pub struct Machine {
    timing: Timing,
    mode: Mode,
    /// When the mode last changed, on the wall clock (for the status).
    since: SystemTime,
    running: bool,
    /// Something happened during the running cycle: run one more after it.
    again: bool,
    first_change: Option<Instant>,
    last_change: Option<Instant>,
    /// A cycle is due at this time: at start, after a server change, a retry, a recheck,
    /// or the safety timer.
    due: Option<Instant>,
    last_tick: Option<(Instant, SystemTime)>,
    last_success: Option<SystemTime>,
    /// The folder is not being watched: scan regularly instead.
    polling: bool,
    /// The server asked for no retry before this time.
    not_before: Option<Instant>,
}

impl Machine {
    /// A daemon just started: a cycle is due at once.
    pub fn new(timing: Timing, now: Instant, wall: SystemTime) -> Machine {
        Machine {
            timing,
            mode: Mode::Idle,
            since: wall,
            running: false,
            again: false,
            first_change: None,
            last_change: None,
            due: Some(now),
            last_tick: None,
            last_success: None,
            polling: false,
            not_before: None,
        }
    }

    /// Whether the folder is watched; when it is not, cycles run every minute instead.
    pub fn set_watched(&mut self, watched: bool, now: Instant) {
        self.polling = !watched;
        if self.polling && !self.running {
            self.cycle_at(now + self.timing.poll);
        }
    }

    fn interval(&self) -> Duration {
        if self.polling {
            self.timing.poll
        } else {
            self.timing.safety
        }
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn since(&self) -> SystemTime {
        self.since
    }

    pub fn last_success(&self) -> Option<SystemTime> {
        self.last_success
    }

    /// What `klenba status` should say the daemon is doing.
    pub fn state(&self) -> DaemonState {
        match (&self.mode, self.running) {
            (Mode::Stopped(_), _) => DaemonState::Stopped,
            (_, true) => DaemonState::Syncing,
            (Mode::Idle, false) => DaemonState::Idle,
            (Mode::Paused(_), false) => DaemonState::Paused,
            (Mode::Offline { .. }, false) => DaemonState::Offline,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match &self.mode {
            Mode::Idle => None,
            Mode::Paused(r) | Mode::Stopped(r) | Mode::Offline { reason: r, .. } => Some(r),
        }
    }

    fn cycle_at(&mut self, at: Instant) {
        self.due = Some(self.due.map_or(at, |d| d.min(at)));
    }

    /// Something in the folder changed.
    pub fn changed(&mut self, now: Instant) {
        if self.running {
            self.again = true;
            return;
        }
        if let Mode::Offline { .. } = self.mode {
            // Retry at once rather than wait out the backoff.
            self.cycle_at(now);
            return;
        }
        self.first_change.get_or_insert(now);
        self.last_change = Some(now);
    }

    /// The computer's network addresses changed. While offline, that may be the network
    /// coming back: retry at once, though never sooner than the server asked. While
    /// online it starts nothing.
    pub fn network_changed(&mut self, now: Instant) {
        if !self.offline() {
            return;
        }
        if self.running {
            self.again = true;
        } else {
            self.cycle_at(self.allowed(now));
        }
    }

    /// Whether the last cycle could not reach the server, so it is being retried.
    pub fn offline(&self) -> bool {
        matches!(self.mode, Mode::Offline { .. })
    }

    /// `now`, or when the server said to retry if that is later.
    fn allowed(&self, now: Instant) -> Instant {
        self.not_before.map_or(now, |at| at.max(now))
    }

    /// The server has changes this computer has not pulled.
    pub fn remote(&mut self, now: Instant) {
        if self.running {
            self.again = true;
        } else {
            self.cycle_at(now);
        }
    }

    /// The clock moved on; notices the computer waking from sleep.
    pub fn tick(&mut self, now: Instant, wall: SystemTime) {
        if let Some((then, then_wall)) = self.last_tick {
            let passed = now.saturating_duration_since(then);
            let passed_wall = wall.duration_since(then_wall).unwrap_or_default();
            if passed_wall > passed + self.timing.wake_jump {
                self.cycle_at(now);
            }
        }
        self.last_tick = Some((now, wall));
    }

    /// When a cycle is next due, if ever.
    pub fn next(&self) -> Option<Instant> {
        if self.running || matches!(self.mode, Mode::Stopped(_)) {
            return None;
        }
        let debounced = match (self.first_change, self.last_change) {
            (Some(first), Some(last)) => {
                Some((last + self.timing.quiet).min(first + self.timing.max_wait))
            }
            _ => None,
        };
        match (self.due, debounced) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether to start a cycle now; if so, it is marked as running.
    pub fn start(&mut self, now: Instant) -> bool {
        if !self.next().is_some_and(|at| at <= now) {
            return false;
        }
        self.running = true;
        self.again = false;
        self.first_change = None;
        self.last_change = None;
        self.due = None;
        true
    }

    /// A cycle ended.
    pub fn done(&mut self, now: Instant, wall: SystemTime, result: Result<(), Failure>) {
        self.running = false;
        self.not_before = None;
        let mode = match result {
            Ok(()) => {
                self.last_success = Some(wall);
                self.cycle_at(now + self.interval());
                Mode::Idle
            }
            Err(Failure::NeedsConfirmation(reason)) => {
                self.cycle_at(now + self.interval());
                Mode::Paused(reason)
            }
            Err(Failure::Folder(reason)) => {
                self.cycle_at(now + self.timing.folder_recheck);
                Mode::Paused(reason)
            }
            Err(Failure::Offline {
                reason,
                retry_after,
            }) => {
                let attempts = match &self.mode {
                    Mode::Offline { attempts, .. } => attempts + 1,
                    _ => 1,
                };
                let doubled = self.timing.backoff_first * 2u32.saturating_pow(attempts - 1);
                let wait = doubled
                    .min(self.timing.backoff_max)
                    .max(retry_after.unwrap_or_default());
                self.cycle_at(now + wait);
                self.not_before = retry_after.map(|after| now + after);
                Mode::Offline { reason, attempts }
            }
            Err(Failure::SignedOut(reason)) => {
                self.due = None;
                Mode::Stopped(reason)
            }
        };
        // "Since" is when this kind of state began: repeated retries keep it.
        if std::mem::discriminant(&mode) != std::mem::discriminant(&self.mode) {
            self.since = wall;
        }
        self.mode = mode;
        if self.again && !matches!(self.mode, Mode::Stopped(_)) {
            self.again = false;
            self.cycle_at(self.allowed(now));
        }
    }
}

#[cfg(test)]
mod tests;
