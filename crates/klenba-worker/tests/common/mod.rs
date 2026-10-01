//! The harness for the Worker's tests: `wrangler dev --env test` on a free port, started
//! once per test binary and stopped when it exits.

#![allow(dead_code)]

use std::fs::File;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId};
use klenba_protocol::{ChunkRef, DeviceId, Op};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

pub struct Worker {
    pub url: String,
    log: PathBuf,
    /// Its stdin is the wrapper's: kept open for as long as the tests run.
    _wrangler: Child,
}

static WORKER: OnceCell<Worker> = OnceCell::const_new();

/// The Worker under `wrangler dev`, started once for all the tests.
pub async fn worker() -> &'static Worker {
    WORKER.get_or_init(start).await
}

async fn start() -> Worker {
    for (tool, arg) in [("npx", "--version"), ("worker-build", "--help")] {
        if Command::new(tool)
            .arg(arg)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            panic!("`{tool}` is not installed: these tests need Node.js and worker-build");
        }
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("wrangler-{}.log", env!("CARGO_CRATE_NAME")));
    let out = File::create(&log).unwrap();
    // Stops wrangler, and the workerd it starts, when the tests end: the wrapper's stdin
    // closes with this process, `read` returns, and the job's process group is stopped.
    // The same if the wrapper itself is stopped, as a timeout around the tests does.
    let script = "set -m; npx --yes wrangler@4 dev --env test --ip 127.0.0.1 --port \"$1\" & \
                  job=$!; trap 'kill -TERM -$job 2>/dev/null; exit' TERM INT HUP; \
                  read _; kill -TERM -$job 2>/dev/null; wait";
    let wrangler = Command::new("sh")
        .args(["-c", script, "sh", &port.to_string()])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("CI", "true")
        .env("WRANGLER_SEND_METRICS", "false")
        .stdin(Stdio::piped())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .expect("sh runs");
    let worker = Worker {
        url: format!("http://127.0.0.1:{port}"),
        log,
        _wrangler: wrangler,
    };
    // The first start builds the Worker, which takes minutes on a cold cache.
    let deadline = Instant::now() + Duration::from_secs(20 * 60);
    let probe = format!("{}/ns/{}/seq", worker.url, NamespaceId::random().to_hex());
    loop {
        if let Ok(response) = reqwest::get(&probe).await
            && response.status().is_success()
        {
            return worker;
        }
        assert!(
            Instant::now() < deadline,
            "wrangler dev did not start:\n{}",
            worker.log_tail()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Requests that get no answer in time fail: a case that panics inside the Worker never
/// answers.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap()
}

impl Worker {
    /// Everything wrangler has printed, panic messages included.
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The end of wrangler's output, for failure messages.
    pub fn log_tail(&self) -> String {
        let text = self.log();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        self.send(Method::GET, path, None).await.unwrap()
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(Method::POST, path, Some(&body)).await.unwrap()
    }

    /// Sends a request, and again if `wrangler dev`'s proxy dropped it on the way to the
    /// Worker, which wrangler itself does only for GET and HEAD. The proxy drops one most
    /// often when it arrives just as the proxy's idle connection to the Worker closes,
    /// about five seconds after its last use.
    ///
    /// Sending again cannot make a test pass wrongly: a request that did reach the Worker
    /// would, run twice, leave an extra sequence value or a conflict, and fail its test.
    ///
    /// `Err` when there is no answer in time.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> reqwest::Result<(u16, Value)> {
        let url = format!("{}{path}", self.url);
        resend(|| {
            let request = client().request(method.clone(), &url);
            match body {
                Some(body) => request.json(body),
                None => request,
            }
        })
        .await
    }
}

/// Sends the request `build` makes, and again if `wrangler dev`'s proxy dropped it, as
/// [`Worker::send`] does, for a request with headers or a body of its own.
pub async fn resend(build: impl Fn() -> reqwest::RequestBuilder) -> reqwest::Result<(u16, Value)> {
    const DROPPED: &str = "Error: Network connection lost.";
    let mut attempt = 1;
    loop {
        let (status, answer) = answer(build().send().await?).await;
        let dropped = status == 500 && answer.as_str().is_some_and(|t| t.starts_with(DROPPED));
        if !dropped || attempt == 3 {
            return Ok((status, answer));
        }
        eprintln!("dropped by wrangler's proxy, sending it again");
        attempt += 1;
    }
}

/// The status and the body: JSON, or else the body's text as a JSON string, since an error
/// from the runtime comes as plain text.
async fn answer(response: reqwest::Response) -> (u16, Value) {
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

/// A namespace no test has used.
pub fn namespace() -> String {
    NamespaceId::random().to_hex()
}

pub fn entry(n: u32) -> EntryId {
    let mut bytes = [0u8; 16];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    bytes[15] = 1;
    EntryId::from_bytes(bytes)
}

pub fn name(n: u32) -> NameTag {
    let mut bytes = [0u8; 32];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    NameTag::from_bytes(bytes)
}

pub fn create(n: u32, name_tag: u32) -> Op {
    Op::Create {
        entry_id: entry(n),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: name(name_tag),
        encrypted_metadata: vec![1],
        chunks: vec![],
    }
}

pub fn update(n: u32, base_rev: u64, chunks: Vec<ChunkRef>) -> Op {
    Op::Update {
        entry_id: entry(n),
        base_rev,
        kind: EntryKind::File,
        encrypted_metadata: vec![2],
        chunks,
    }
}

/// Commits `ops` to `ns`; each result as `("ok", seq)` or `(code, 0)`.
pub async fn commit(w: &Worker, ns: &str, ops: Vec<Op>) -> Vec<(String, u64)> {
    let body = json!({
        "device": DeviceId::from_bytes([0xdd; 16]).to_hex(),
        "now": 1000,
        "ops": ops,
    });
    let (status, answer) = w.post(&format!("/ns/{ns}/commit"), body).await;
    assert_eq!(status, 200, "{answer}\n{}", w.log_tail());
    answer["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| match r.get("ok") {
            Some(ok) => ("ok".to_owned(), ok["seq"].as_u64().unwrap()),
            None => (r["conflict"]["code"].as_str().unwrap().to_owned(), 0),
        })
        .collect()
}

pub async fn seq(w: &Worker, ns: &str) -> u64 {
    let (status, answer) = w.get(&format!("/ns/{ns}/seq")).await;
    assert_eq!(status, 200, "{answer}");
    answer.as_u64().unwrap()
}
