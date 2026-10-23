//! The background daemon: runs the sync whenever the folder or the server changes, pauses
//! with a reason when it cannot go ahead, and says what it is doing in `status.json`.
//!
//! ```text
//!   watcher ----changed----+
//!   waiter  ----remote-----+--> machine (when to run) --> cycle = Syncer::run
//!   clock   ----tick-------+                                  |
//!                                         status.json, log <--+
//! ```

pub mod localnet;
pub mod log;
pub mod machine;
pub mod network;
pub mod program;
pub mod service;
pub mod wait;
pub mod watch;

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, watch as channel};
use zeroize::Zeroizing;

use self::log::Log;
use self::machine::{Failure, Machine, Mode, Timing};
use self::program::{Checked, Program};
use self::wait::{WaitTiming, wait_for_changes};
use self::watch::{Event, Watcher};
use crate::config::{self, Paths};
use crate::error::{Error, ErrorKind, Result};
use crate::keystore::KeyStore;
use crate::prompt::Prompt;
use crate::sync::folder::folder_of;
use crate::sync::lock::take_daemon_lock;
use crate::sync::run::{Options, Report, Syncer};
use crate::sync::skipped::{self, NotSynced};
use crate::sync::status::{self, DaemonStatus};

/// Said in the status when the folder cannot be watched.
pub const UNWATCHED: &str = "this computer lets klenba watch too few folders (fs.inotify.max_user_watches), \
                             so it checks for changes every minute instead; raising that limit makes it quicker";

#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub timing: Timing,
    pub wait: WaitTiming,
    /// How often the clock is looked at, for cycles that fall due and waking from sleep.
    pub tick: Duration,
    pub log: Log,
    /// Where the computer's addresses come from.
    pub network: network::Shared,
    /// How often the addresses are read while offline.
    pub network_check: Duration,
    /// The program watched for updates. `None` is the one running, on Linux; elsewhere
    /// the service runs a copy that updates never replace, so nothing is watched.
    pub program: Option<PathBuf>,
    /// How often the program is looked at.
    pub update_check: Duration,
}

impl Default for DaemonOptions {
    fn default() -> DaemonOptions {
        DaemonOptions {
            timing: Timing::default(),
            wait: WaitTiming::default(),
            tick: Duration::from_secs(1),
            log: Log::Stderr,
            network: network::Shared(Arc::new(network::System)),
            network_check: Duration::from_secs(2),
            program: None,
            update_check: Duration::from_secs(2),
        }
    }
}

/// Why the daemon ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// Asked to stop.
    Shutdown,
    /// This computer was signed out; the status says so.
    SignedOut,
    /// A new version of klenba was installed at `program`: run it in this one's place.
    Updated { program: PathBuf },
}

/// Nobody is there to answer; whatever the run says goes to the log.
struct Unattended<'a>(&'a Log);

impl Prompt for Unattended<'_> {
    fn secret(&mut self, _label: &str) -> Result<Zeroizing<String>> {
        Err(Error::new(ErrorKind::Aborted, "nobody is there to answer"))
    }

    fn line(&mut self, _label: &str) -> Result<String> {
        Err(Error::new(ErrorKind::Aborted, "nobody is there to answer"))
    }

    fn say(&mut self, text: &str) {
        self.0.line(text);
    }

    fn interactive(&self) -> bool {
        false
    }
}

/// A task that is stopped when this is dropped.
struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn unix(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// What the daemon knows beyond the machine: for the status and the log.
#[derive(Default)]
struct Shown {
    /// What the last cycle left out; also what the log has already said.
    skipped: Vec<NotSynced>,
    notes: Vec<String>,
    logged_mode: Option<std::mem::Discriminant<Mode>>,
}

fn write_status(paths: &Paths, machine: &Machine, shown: &Shown) {
    let status = DaemonStatus {
        state: machine.state(),
        since: unix(machine.since()),
        reason: machine.reason().map(str::to_owned),
        last_success: machine.last_success().map(unix),
        not_synced: shown.skipped.clone(),
        notes: shown.notes.clone(),
        version: Some(env!("KLENBA_COMMIT").into()),
    };
    // Losing a status update is not worth stopping the daemon for.
    let _ = status::write(paths, &status);
}

/// Logs a change of state (not every retry).
fn log_state(log: &Log, machine: &Machine, shown: &mut Shown) {
    let mode = std::mem::discriminant(machine.mode());
    if shown.logged_mode == Some(mode) {
        return;
    }
    let first = shown.logged_mode.is_none();
    shown.logged_mode = Some(mode);
    match machine.mode() {
        Mode::Idle if first => {}
        Mode::Idle => log.line("syncing again"),
        Mode::Paused(reason) => log.line(&format!("paused: {reason}")),
        Mode::Offline { reason, .. } => log.line(&format!("offline, retrying: {reason}")),
        Mode::Stopped(reason) => log.line(&format!("stopped: {reason}")),
    }
}

/// Logs what a cycle did, if it did anything, and items newly left out, one line per
/// reason.
fn log_report(log: &Log, report: &Report, shown: &mut Shown) {
    let changed = report.uploaded
        + report.downloaded
        + report.moved
        + report.deleted_here
        + report.deleted_there
        > 0
        || !report.conflicts.is_empty();
    if changed {
        if let Some(summary) = report.lines(false).first() {
            log.line(summary);
        }
        for copy in &report.conflicts {
            log.line(&format!(
                "conflicted copy: {copy} (both sides changed it; both versions are kept)"
            ));
        }
    }
    let before: HashSet<&NotSynced> = shown.skipped.iter().collect();
    let new: Vec<NotSynced> = report
        .skipped
        .iter()
        .filter(|s| !before.contains(s))
        .cloned()
        .collect();
    for line in skipped::summarize(&new) {
        log.line(&line);
    }
    shown.skipped = report.skipped.clone();
}

fn on_watch(
    event: Option<Event>,
    machine: &mut Machine,
    watcher: &mut Option<Watcher>,
    limited: &mut bool,
    shown: &mut Shown,
    log: &Log,
) {
    let now = Instant::now();
    match event {
        Some(Event::Changed) => machine.changed(now),
        Some(Event::LimitReached) => {
            *watcher = None;
            unwatchable(machine, limited, shown, log);
        }
        Some(Event::Failed(_)) | None => {
            // Sync now, and watch again after the next cycle.
            *watcher = None;
            machine.changed(now);
        }
    }
}

fn unwatchable(machine: &mut Machine, limited: &mut bool, shown: &mut Shown, log: &Log) {
    if !*limited {
        log.line(UNWATCHED);
    }
    *limited = true;
    machine.set_watched(false, Instant::now());
    shown.notes = vec![UNWATCHED.to_owned()];
}

/// Watches the folder if it is not watched yet and can be.
fn ensure_watcher(
    folder: &Path,
    machine: &mut Machine,
    watcher: &mut Option<Watcher>,
    limited: &mut bool,
    shown: &mut Shown,
    log: &Log,
) {
    if watcher.is_some() || *limited || !folder.is_dir() {
        return;
    }
    match Watcher::start(folder) {
        Ok(started) => {
            *watcher = Some(started);
            machine.set_watched(true, Instant::now());
        }
        Err(Event::LimitReached) => unwatchable(machine, limited, shown, log),
        Err(_) => machine.set_watched(false, Instant::now()),
    }
}

/// Looks at the program again: the path to switch to, once another version is there.
async fn updated(program: &mut Program, log: &Log) -> Option<PathBuf> {
    match program.check().await {
        Checked::Unchanged => None,
        Checked::Updated(version) => {
            log.line(&format!("klenba was updated to {version}; switching to it"));
            Some(program.path().to_owned())
        }
        Checked::DoesNotRun(reason) => {
            log.line(&format!(
                "{} was replaced by a program that does not run ({reason}); still running klenba {}",
                program.path().display(),
                crate::VERSION
            ));
            None
        }
    }
}

async fn next_event(watcher: &mut Option<Watcher>) -> Option<Event> {
    match watcher {
        Some(w) => w.next().await,
        None => std::future::pending().await,
    }
}

async fn cycle(
    syncer: &mut Option<Syncer>,
    paths: &Paths,
    store: &Arc<dyn KeyStore>,
    log: &Log,
) -> Result<Report> {
    if syncer.is_none() {
        *syncer = Some(Syncer::open(paths, store.clone()).await?);
    }
    let mut prompt = Unattended(log);
    syncer
        .as_ref()
        .expect("opened")
        .run(&Options::default(), &mut prompt)
        .await
}

/// Runs the daemon until `shutdown` completes or the computer is signed out.
pub async fn run(
    paths: &Paths,
    store: Arc<dyn KeyStore>,
    options: DaemonOptions,
    shutdown: impl Future<Output = ()>,
) -> Result<Exit> {
    let config = config::require(paths)?;
    let Some(_daemon) = take_daemon_lock(paths)? else {
        return Err(Error::usage(
            "a klenba daemon is already running for this account on this computer",
        ));
    };
    let folder = folder_of(&config)?;
    let log = &options.log;
    log.line(&format!(
        "klenba daemon started, syncing {}",
        folder.display()
    ));

    let mut machine = Machine::new(options.timing, Instant::now(), SystemTime::now());
    let mut shown = Shown::default();
    let mut syncer: Option<Syncer> = None;
    let mut watcher: Option<Watcher> = None;
    let mut limited = false;
    let (cursor, cursor_rx) = channel::channel(0u64);
    let (remote_tx, mut remote) = mpsc::unbounded_channel::<()>();
    let mut waiter: Option<Task> = None;
    tokio::pin!(shutdown);
    ensure_watcher(
        &folder,
        &mut machine,
        &mut watcher,
        &mut limited,
        &mut shown,
        log,
    );
    write_status(paths, &machine, &shown);

    let mut addresses = network::Watch::default();
    let mut checked = Instant::now();
    let running_program = cfg!(target_os = "linux")
        .then(std::env::current_exe)
        .and_then(std::result::Result::ok);
    let mut program = options
        .program
        .clone()
        .or(running_program)
        .map(Program::new);
    let mut looked = Instant::now();
    loop {
        // While offline, a change of addresses may be the network coming back.
        if !machine.offline() {
            addresses.reset();
        } else if checked.elapsed() >= options.network_check {
            checked = Instant::now();
            if addresses.changed(options.network.0.as_ref()) {
                log.line("the network changed; trying again");
                machine.network_changed(Instant::now());
            }
        }
        let now = Instant::now();
        let mut wake = machine
            .next()
            .map_or(now + options.tick, |at| at.min(now + options.tick));
        if machine.offline() {
            wake = wake.min(checked + options.network_check);
        }
        if program.is_some() {
            wake = wake.min(looked + options.update_check);
        }
        tokio::select! {
            () = &mut shutdown => {
                log.line("klenba daemon stopping");
                return Ok(Exit::Shutdown);
            }
            event = next_event(&mut watcher) => on_watch(event, &mut machine, &mut watcher, &mut limited, &mut shown, log),
            Some(()) = remote.recv() => machine.remote(Instant::now()),
            () = tokio::time::sleep_until(wake.into()) => machine.tick(Instant::now(), SystemTime::now()),
        }
        // Only between cycles, so that one under way finishes first; the new program
        // runs a cycle as it starts.
        if let Some(watched) = &mut program
            && looked.elapsed() >= options.update_check
        {
            looked = Instant::now();
            if let Some(program) = updated(watched, log).await {
                return Ok(Exit::Updated { program });
            }
        }
        if !machine.start(Instant::now()) {
            continue;
        }
        write_status(paths, &machine, &shown);

        // Run the cycle, still taking in changes while it runs.
        let result = {
            let running = cycle(&mut syncer, paths, &store, log);
            tokio::pin!(running);
            loop {
                tokio::select! {
                    result = &mut running => break result,
                    () = &mut shutdown => {
                        log.line("klenba daemon stopping");
                        return Ok(Exit::Shutdown);
                    }
                    event = next_event(&mut watcher) => on_watch(event, &mut machine, &mut watcher, &mut limited, &mut shown, log),
                    Some(()) = remote.recv() => machine.remote(Instant::now()),
                }
            }
        };

        let mut failure = result.as_ref().err().map(Failure::of);
        if let (Err(e), Some(Failure::Offline { reason, .. })) = (&result, &mut failure)
            && let Some(blocked) = localnet::explain(e, &config.server).await
        {
            *reason = blocked.to_owned();
        }
        machine.done(
            Instant::now(),
            SystemTime::now(),
            failure.clone().map_or(Ok(()), Err),
        );
        match (&result, &failure) {
            (Ok(report), _) => {
                log_report(log, report, &mut shown);
                if let Some(s) = &syncer {
                    if let Ok(at) = s.cursor().await {
                        let _ = cursor.send(at);
                    }
                    if waiter.is_none() {
                        let (client, namespace) =
                            (s.session().client.clone(), s.session().config.namespace_id);
                        waiter = Some(Task(tokio::spawn(wait_for_changes(
                            client,
                            namespace,
                            cursor_rx.clone(),
                            remote_tx.clone(),
                            options.wait,
                        ))));
                    }
                }
                ensure_watcher(
                    &folder,
                    &mut machine,
                    &mut watcher,
                    &mut limited,
                    &mut shown,
                    log,
                );
            }
            (Err(_), Some(Failure::Folder(_))) => {
                // Whatever was watched may be gone; watch again once the folder is back.
                watcher = None;
            }
            _ => {}
        }
        log_state(log, &machine, &mut shown);
        write_status(paths, &machine, &shown);
        if matches!(machine.mode(), Mode::Stopped(_)) {
            return Ok(Exit::SignedOut);
        }
    }
}
