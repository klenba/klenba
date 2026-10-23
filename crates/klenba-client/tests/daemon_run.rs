//! The daemon end to end: two computers on one account and a real server, the daemon
//! running in-process with short timings.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::Computer;
use klenba_client::daemon::log::Log;
use klenba_client::daemon::machine::Timing;
use klenba_client::daemon::network::{self, Scripted};
use klenba_client::daemon::wait::WaitTiming;
use klenba_client::daemon::{self, DaemonOptions, Exit};
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::run::Options;
use klenba_client::sync::status::{self, DaemonState};
use klenba_server::testing::TestServer;
use tokio::sync::oneshot;

fn fast() -> Timing {
    Timing {
        quiet: Duration::from_millis(200),
        max_wait: Duration::from_secs(1),
        safety: Duration::from_secs(30),
        poll: Duration::from_secs(1),
        folder_recheck: Duration::from_millis(300),
        backoff_first: Duration::from_millis(100),
        backoff_max: Duration::from_millis(500),
        wake_jump: Duration::from_secs(60),
    }
}

struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<klenba_client::Result<Exit>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Running {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    async fn stop(mut self) -> Exit {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.await.unwrap().unwrap()
    }
}

fn start_with(c: &Computer, timing: Timing) -> Running {
    start_on(c, timing, Scripted::default())
}

/// The daemon, with the computer's addresses as `network` says.
fn start_on(c: &Computer, timing: Timing, network: Scripted) -> Running {
    launch(c, timing, network, None)
}

/// The daemon, watching `program` for updates as if it ran from there.
fn start_watching(c: &Computer, program: PathBuf) -> Running {
    launch(c, fast(), Scripted::default(), Some(program))
}

fn launch(c: &Computer, timing: Timing, network: Scripted, program: Option<PathBuf>) -> Running {
    let (log, lines) = Log::memory();
    let options = DaemonOptions {
        timing,
        wait: WaitTiming {
            hold: Duration::from_secs(1),
            grace: Duration::from_secs(2),
            backoff_first: Duration::from_millis(100),
            backoff_max: Duration::from_millis(500),
        },
        tick: Duration::from_millis(50),
        log,
        network: network::Shared(Arc::new(network)),
        network_check: Duration::from_millis(100),
        program,
        update_check: Duration::from_millis(100),
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let (paths, store) = (c.paths.clone(), c.store());
    let task = tokio::spawn(async move {
        daemon::run(&paths, store, options, async {
            let _ = stopped.await;
        })
        .await
    });
    Running {
        stop: Some(stop),
        task,
        log: lines,
    }
}

fn start(c: &Computer) -> Running {
    start_with(c, fast())
}

/// Waits up to ten seconds for `check` to hold.
async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn state(c: &Computer) -> Option<DaemonState> {
    status::read(&c.paths).map(|s| s.state)
}

async fn two_computers() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    (server, a, b)
}

#[tokio::test]
async fn a_change_arrives_without_a_command() {
    let (_server, a, b) = two_computers().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    a.write("docs/new.txt", "from the laptop");
    a.synced().await;
    eventually("the file on the desktop", || {
        b.path("docs/new.txt").exists()
    })
    .await;
    assert_eq!(b.read("docs/new.txt"), "from the laptop");
    assert_eq!(daemon.stop().await, Exit::Shutdown);
}

#[tokio::test]
async fn a_local_change_is_sent_without_a_command() {
    let (_server, a, b) = two_computers().await;
    let daemon = start(&a);
    eventually("the first cycle", || state(&a) == Some(DaemonState::Idle)).await;

    a.write("mine.txt", "written on the laptop");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        b.synced().await;
        if b.path("mine.txt").exists() {
            break;
        }
        assert!(Instant::now() < deadline, "never reached the server");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    daemon.stop().await;
}

#[tokio::test]
async fn a_second_daemon_is_refused() {
    let (_server, _a, b) = two_computers().await;
    let first = start(&b);
    eventually("the first daemon", || state(&b).is_some()).await;
    let second = daemon::run(&b.paths, b.store(), DaemonOptions::default(), async {})
        .await
        .unwrap_err();
    assert!(second.to_string().contains("already running"), "{second}");
    assert!(!first.task.is_finished(), "the first keeps running");
    first.stop().await;
}

#[tokio::test]
async fn many_files_are_uploaded_in_a_few_cycles() {
    let (_server, a, b) = two_computers().await;
    let daemon = start(&a);
    eventually("the first cycle", || state(&a) == Some(DaemonState::Idle)).await;

    for i in 0..500 {
        a.write(&format!("copied/f{i:03}.txt"), &format!("file {i}"));
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        b.synced().await;
        if b.tree().len() == 501 {
            break;
        }
        assert!(Instant::now() < deadline, "only {} arrived", b.tree().len());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let cycles = daemon
        .log()
        .iter()
        .filter(|l| l.starts_with("Synced:"))
        .count();
    assert!(cycles <= 5, "{cycles} cycles: {:?}", daemon.log());
    daemon.stop().await;
}

#[tokio::test]
async fn a_mass_deletion_pauses_until_someone_confirms() {
    let (_server, a, b) = two_computers().await;
    for i in 0..40 {
        a.write(&format!("f{i:02}.txt"), "content");
    }
    a.synced().await;
    b.synced().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    for i in 0..40 {
        a.remove(&format!("f{i:02}.txt"));
    }
    let allow = Options {
        allow_deletes: true,
        ..Default::default()
    };
    a.sync_with(&allow).await.unwrap();

    eventually("the pause", || state(&b) == Some(DaemonState::Paused)).await;
    let paused = status::read(&b.paths).unwrap();
    assert!(
        paused
            .reason
            .as_deref()
            .unwrap()
            .contains("--allow-deletes"),
        "{paused:?}"
    );
    assert_eq!(b.tree().len(), 40, "nothing deleted while paused");
    assert!(
        daemon.log().iter().any(|l| l.starts_with("paused: ")),
        "{:?}",
        daemon.log()
    );

    // Confirmed by hand: the deletions happen, and the daemon carries on.
    b.sync_with(&allow).await.unwrap();
    assert!(b.tree().is_empty());
    eventually("idle again", || state(&b) == Some(DaemonState::Idle)).await;
    daemon.stop().await;
}

#[tokio::test]
async fn an_unplugged_drive_pauses_until_it_is_back() {
    let (_server, a, b) = two_computers().await;
    a.write("keep.txt", "keep");
    a.synced().await;
    b.synced().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    let away = b.folder.with_file_name("Klenba-on-the-drive");
    std::fs::rename(&b.folder, &away).unwrap();
    a.write("while-away.txt", "wakes the desktop");
    a.synced().await;
    eventually("the pause", || state(&b) == Some(DaemonState::Paused)).await;
    assert!(
        status::read(&b.paths)
            .unwrap()
            .reason
            .unwrap()
            .contains("missing")
    );
    assert!(!b.folder.exists(), "nothing recreated in its place");

    std::fs::rename(&away, &b.folder).unwrap();
    eventually("back to syncing", || b.path("while-away.txt").exists()).await;
    eventually("idle", || state(&b) == Some(DaemonState::Idle)).await;

    // Watched again: a local change goes out without waiting for the safety timer.
    b.write("after.txt", "back");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        a.synced().await;
        if a.path("after.txt").exists() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the folder was not watched again"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    daemon.stop().await;
}

#[tokio::test]
async fn offline_then_back_without_a_restart() {
    let (mut server, a, b) = two_computers().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    server.stop().await;
    b.write("offline.txt", "written while the server was away");
    eventually("offline", || state(&b) == Some(DaemonState::Offline)).await;
    assert!(
        daemon
            .log()
            .iter()
            .any(|l| l.starts_with("offline, retrying")),
        "{:?}",
        daemon.log()
    );

    server.restart().await;
    eventually("online again", || state(&b) == Some(DaemonState::Idle)).await;
    a.synced().await;
    assert_eq!(a.read("offline.txt"), "written while the server was away");
    assert!(
        daemon.log().iter().any(|l| l == "syncing again"),
        "{:?}",
        daemon.log()
    );
    daemon.stop().await;
}

/// Offline long enough that the next retry is half a minute away: the network coming
/// back retries at once.
#[tokio::test]
async fn the_network_coming_back_retries_at_once() {
    let (mut server, a, b) = two_computers().await;
    let network = Scripted::default();
    network.set(&["lo 127.0.0.1", "wlan0 192.168.1.20"]);
    let slow_backoff = Timing {
        backoff_first: Duration::from_secs(30),
        backoff_max: Duration::from_secs(60),
        ..fast()
    };
    let daemon = start_on(&b, slow_backoff, network.clone());
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    // The Wi-Fi goes: the server is unreachable, and the address goes with it.
    server.stop().await;
    b.write("offline.txt", "written while the network was away");
    eventually("offline", || state(&b) == Some(DaemonState::Offline)).await;
    network.set(&["lo 127.0.0.1"]);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // It comes back, with an address: no need to wait out the 30 seconds.
    server.restart().await;
    network.set(&["lo 127.0.0.1", "wlan0 192.168.1.21"]);
    eventually("online again", || state(&b) == Some(DaemonState::Idle)).await;
    assert!(
        daemon
            .log()
            .iter()
            .any(|l| l == "the network changed; trying again"),
        "{:?}",
        daemon.log()
    );
    a.synced().await;
    assert_eq!(a.read("offline.txt"), "written while the network was away");
    daemon.stop().await;
}

#[tokio::test]
async fn a_revoked_device_stops_its_daemon() {
    let (_server, a, b) = two_computers().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    let config = std::fs::read_to_string(b.paths.config_dir.join("config.toml")).unwrap();
    let device = config
        .lines()
        .find_map(|l| l.strip_prefix("device_id = \""))
        .unwrap()
        .trim_end_matches('"')
        .to_owned();
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    klenba_client::account::revoke_device(&a.paths, &mut quiet, a.store(), &device[..8])
        .await
        .unwrap();

    b.write("after.txt", "never sent");
    let exit = tokio::time::timeout(Duration::from_secs(10), daemon.task)
        .await
        .unwrap();
    assert_eq!(exit.unwrap().unwrap(), Exit::SignedOut);
    let stopped = status::read(&b.paths).unwrap();
    assert_eq!(stopped.state, DaemonState::Stopped);
    assert!(stopped.reason.unwrap().contains("signed out"));
}

#[tokio::test]
async fn quiet_when_idle() {
    let (_server, _a, b) = two_computers().await;
    let daemon = start_with(
        &b,
        Timing {
            safety: Duration::from_millis(300),
            ..fast()
        },
    );
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;
    let before = daemon.log().len();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        daemon.log().len(),
        before,
        "idle cycles log nothing: {:?}",
        daemon.log()
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_manual_sync_takes_its_turn_with_the_daemon() {
    let (_server, a, b) = two_computers().await;
    let daemon = start(&b);
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;
    for round in 0..5 {
        a.write(&format!("round{round}.txt"), "from the laptop");
        a.synced().await;
        b.write(&format!("mine{round}.txt"), "from the desktop");
        b.synced().await;
    }
    a.synced().await;
    b.synced().await;
    assert_eq!(a.tree(), b.tree());
    assert_eq!(
        b.tree().len(),
        10,
        "nothing duplicated or lost: {:?}",
        b.tree()
    );
    assert!(!b.tree().keys().any(|p| p.contains("conflicted copy")));
    daemon.stop().await;
}

/// A directory holding `klenba`, a stand-in for the program the daemon runs.
struct Bin {
    dir: tempfile::TempDir,
}

impl Bin {
    fn new() -> Bin {
        let bin = Bin {
            dir: tempfile::tempdir().unwrap(),
        };
        bin.install(&format!("klenba {}", klenba_client::VERSION), 0o755);
        bin
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("klenba")
    }

    /// Installs a program whose `--version` prints `version`, renamed over the old one as
    /// a package manager does.
    fn install(&self, version: &str, mode: u32) {
        let new = self.dir.path().join("klenba.new");
        std::fs::write(&new, format!("#!/bin/sh\necho '{version}'\n")).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::rename(&new, self.path()).unwrap();
    }
}

const NEWER: &str = "klenba 9.9.9 (fffffff)";

fn switching(log: &[String]) -> usize {
    log.iter()
        .filter(|l| *l == &format!("klenba was updated to {NEWER}; switching to it"))
        .count()
}

/// Waits up to `limit` for the daemon to end by itself.
async fn ended(daemon: Running, limit: Duration) -> (Exit, Vec<String>) {
    let log = daemon.log.clone();
    let exit = tokio::time::timeout(limit, daemon.task)
        .await
        .expect("the daemon did not switch")
        .unwrap()
        .unwrap();
    let lines = log.lock().unwrap().clone();
    (exit, lines)
}

#[tokio::test]
async fn an_update_while_idle_switches_to_it() {
    let (_server, _a, b) = two_computers().await;
    let bin = Bin::new();
    let daemon = start_watching(&b, bin.path());
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    bin.install(NEWER, 0o755);
    let (exit, log) = ended(daemon, Duration::from_secs(10)).await;
    assert_eq!(
        exit,
        Exit::Updated {
            program: bin.path()
        }
    );
    assert_eq!(switching(&log), 1, "{log:?}");
}

#[tokio::test]
async fn an_update_during_a_sync_waits_for_it() {
    let (_server, a, b) = two_computers().await;
    let bin = Bin::new();
    let daemon = start_watching(&a, bin.path());
    eventually("the first cycle", || state(&a) == Some(DaemonState::Idle)).await;

    for i in 0..500 {
        a.write(&format!("copied/f{i:03}.txt"), &format!("file {i}"));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while state(&a) != Some(DaemonState::Syncing) {
        assert!(Instant::now() < deadline, "never started syncing");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    bin.install(NEWER, 0o755);
    // However long the upload under way takes: on a busy CI runner, many seconds.
    let (exit, log) = ended(daemon, Duration::from_secs(60)).await;
    assert_eq!(
        exit,
        Exit::Updated {
            program: bin.path()
        }
    );
    // The cycle under way ended, and said what it did, before the switch.
    let synced = log.iter().position(|l| l.starts_with("Synced:"));
    let switched = log.iter().position(|l| l.starts_with("klenba was updated"));
    assert!(synced < switched, "{log:?}");
    assert!(synced.is_some(), "{log:?}");
    assert_eq!(state(&a), Some(DaemonState::Idle));
    b.synced().await;
    assert!(b.tree().len() > 1, "the upload reached the server");
}

#[tokio::test]
async fn the_same_version_again_changes_nothing() {
    let (_server, a, b) = two_computers().await;
    let bin = Bin::new();
    let daemon = start_watching(&b, bin.path());
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    bin.install(&format!("klenba {}", klenba_client::VERSION), 0o755);
    tokio::time::sleep(Duration::from_millis(500)).await;
    a.write("after.txt", "from the laptop");
    a.synced().await;
    eventually("the file on the desktop", || b.path("after.txt").exists()).await;
    assert!(!daemon.task.is_finished());
    let log = daemon.log();
    assert!(!log.iter().any(|l| l.contains("klenba was")), "{log:?}");
    daemon.stop().await;
}

#[tokio::test]
async fn a_program_that_does_not_run_is_logged_once() {
    let (_server, a, b) = two_computers().await;
    let bin = Bin::new();
    let daemon = start_watching(&b, bin.path());
    eventually("the first cycle", || state(&b) == Some(DaemonState::Idle)).await;

    bin.install(NEWER, 0o644);
    tokio::time::sleep(Duration::from_millis(500)).await;
    a.write("after.txt", "from the laptop");
    a.synced().await;
    eventually("the file on the desktop", || b.path("after.txt").exists()).await;
    assert!(!daemon.task.is_finished(), "it keeps syncing");
    let log = daemon.log();
    let said: Vec<&String> = log.iter().filter(|l| l.contains("does not run")).collect();
    assert_eq!(said.len(), 1, "{log:?}");
    assert!(
        said[0].starts_with(&format!("{} was replaced", bin.path().display())),
        "{}",
        said[0]
    );
    daemon.stop().await;
}
