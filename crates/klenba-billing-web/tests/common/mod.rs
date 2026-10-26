//! The harness for the billing Worker's tests: the Worker, built with its test routes,
//! under Miniflare (`tests/miniflare.mjs`) on a port it chooses, started once per test
//! binary and stopped when it exits. As the API Worker's harness does
//! (`crates/klenba-worker/tests/common/mod.rs`).

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tokio::sync::OnceCell;

pub struct Worker {
    pub url: String,
    /// A stand-in for the servers the Worker calls, which says what it was asked.
    pub world_url: String,
    log: PathBuf,
    /// Its stdin is the wrapper's: kept open for as long as the tests run.
    _miniflare: Child,
}

static WORKER: OnceCell<Worker> = OnceCell::const_new();

pub async fn worker() -> &'static Worker {
    WORKER.get_or_init(start).await
}

impl Worker {
    /// Everything the build and Miniflare printed, the Worker's console included.
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }
}

fn run(what: &str, command: &mut Command, log: &File) {
    let status = command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(log.try_clone().unwrap())
        .stderr(log.try_clone().unwrap())
        .status()
        .unwrap_or_else(|e| panic!("{what} did not run ({e}): these tests need it"));
    assert!(status.success(), "{what} failed: see the log");
}

async fn start() -> Worker {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let name = env!("CARGO_CRATE_NAME");
    let log = tmp.join(format!("miniflare-{name}.log"));
    let out = File::create(&log).unwrap();
    // A fresh store each time, so no test meets another run's data.
    let storage = tmp.join(format!("miniflare-{name}-storage"));
    let _ = std::fs::remove_dir_all(&storage);

    if !crate_dir.join("node_modules/miniflare").exists() {
        run(
            "npm ci",
            Command::new("npm").args(["ci", "--no-audit", "--no-fund"]),
            &out,
        );
    }
    run(
        "worker-build",
        Command::new("worker-build").args(["--release", "--features", "test-routes"]),
        &out,
    );

    // Stops Miniflare, and the workerd it starts, when the tests end: the wrapper's stdin
    // closes with this process, `read` returns, and the job's process group is stopped.
    let script = "set -m; node tests/miniflare.mjs \"$PWD\" \"$1\" \"$2\" & \
                  job=$!; trap 'kill -TERM -$job 2>/dev/null; exit' TERM INT HUP; \
                  read _; kill -TERM -$job 2>/dev/null; wait";
    let miniflare = Command::new("sh")
        .args(["-c", script, "sh", "0"])
        .arg(&storage)
        .current_dir(&crate_dir)
        .stdin(Stdio::piped())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .expect("sh runs");
    let deadline = Instant::now() + Duration::from_secs(60);
    let (url, world_url) = loop {
        let printed = std::fs::read_to_string(&log).unwrap_or_default();
        let after = |prefix: &str| {
            printed
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix))
                .map(|url| url.trim_end_matches('/').to_owned())
        };
        if let (Some(url), Some(world)) = (after("ready on "), after("world on ")) {
            break (url, world);
        }
        assert!(
            Instant::now() < deadline,
            "Miniflare did not say where it listens:\n{printed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    Worker {
        url,
        world_url,
        log,
        _miniflare: miniflare,
    }
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap()
}
