//! The harness for the Worker's tests: the Worker, built with the `conformance` feature,
//! under Miniflare (`tests/miniflare.mjs`) on a port it chooses, started once per test
//! binary and stopped when it exits. Miniflare serves it inside its own workerd process,
//! so no proxy sits between the tests and the Worker. Every request the harness sends
//! carries the test token the test routes need: the admin token.
//!
//! With `KLENBA_WORKER_URL` set, the tests run against that Worker instead, deployed with
//! the same feature (`wrangler.toml`'s `cloudtest` environment), and with
//! `KLENBA_ADMIN_TOKEN` as its admin token and `KLENBA_BACKUP_KEY` as its backup key.

#![allow(dead_code)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use klenba_api_conformance::Backend;
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::{ChunkRef, DeviceId, Op};
use klenba_server::store::{AccountStore, AccountTx};
use klenba_server::testing::TestServer;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

pub struct Worker {
    pub url: String,
    /// Where the Worker's objects and bucket keep their files, under Miniflare.
    pub storage: Option<PathBuf>,
    /// What the build and Miniflare print.
    log: Option<PathBuf>,
    /// Its stdin is the wrapper's: kept open for as long as the tests run.
    _miniflare: Option<Child>,
}

static WORKER: OnceCell<Worker> = OnceCell::const_new();

/// The Worker under Miniflare, started once for all the tests, or the deployed one at
/// `KLENBA_WORKER_URL`.
pub async fn worker() -> &'static Worker {
    WORKER.get_or_init(start).await
}

/// The Worker's backup key: `KLENBA_BACKUP_KEY` for a deployed Worker, otherwise the one
/// `tests/miniflare.mjs` sets.
pub fn backup_key() -> klenba_core::backup::BackupKey {
    let hex = std::env::var("KLENBA_BACKUP_KEY").unwrap_or_else(|_| {
        "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0".into()
    });
    klenba_core::backup::BackupKey::parse(&hex).expect("KLENBA_BACKUP_KEY is a backup key")
}

/// The commit the build script records for this checkout, as the Worker built here
/// reports it: abbreviated, `-dirty` when tracked files differ from it, `unknown` without
/// git.
pub fn this_commit() -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(env!("CARGO_MANIFEST_DIR"))
            .args(args)
            .output()
            .ok()
    };
    let Some(head) = git(&["rev-parse", "--short", "HEAD"]).filter(|o| o.status.success()) else {
        return "unknown".into();
    };
    let commit = String::from_utf8(head.stdout).unwrap().trim().to_owned();
    match git(&["diff", "--quiet", "HEAD", "--"]).and_then(|o| o.status.code()) {
        Some(0) => commit,
        Some(1) => format!("{commit}-dirty"),
        _ => "unknown".into(),
    }
}

/// The Worker's admin token: `KLENBA_ADMIN_TOKEN` for a deployed Worker, otherwise the
/// one `tests/miniflare.mjs` sets.
pub fn admin_token() -> String {
    std::env::var("KLENBA_ADMIN_TOKEN").unwrap_or_else(|_| "test-admin-token".into())
}

/// The Worker's provisioning token: `KLENBA_PROVISIONING_TOKEN` for a deployed Worker,
/// otherwise the one `tests/miniflare.mjs` sets.
pub fn provisioning_token() -> String {
    std::env::var("KLENBA_PROVISIONING_TOKEN").unwrap_or_else(|_| "test-provisioning-token".into())
}

/// The Worker's deletion token, as [`provisioning_token`] is.
pub fn deletion_token() -> String {
    std::env::var("KLENBA_DELETION_TOKEN").unwrap_or_else(|_| "test-deletion-token".into())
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
    let worker = match std::env::var("KLENBA_WORKER_URL") {
        Ok(url) => Worker {
            url: url.trim_end_matches('/').to_owned(),
            storage: None,
            log: None,
            _miniflare: None,
        },
        Err(_) => start_miniflare().await,
    };
    let deadline = Instant::now() + Duration::from_secs(5 * 60);
    let probe = format!("{}/ns/{}/seq", worker.url, NamespaceId::random().to_hex());
    loop {
        if let Ok(response) = client().get(&probe).send().await
            && response.status().is_success()
        {
            return worker;
        }
        assert!(
            Instant::now() < deadline,
            "the Worker did not start:\n{}",
            worker.log_tail()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn start_miniflare() -> Worker {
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
    let build = ["--release", "--features", "conformance"];
    run(
        "worker-build",
        Command::new("worker-build").args(build),
        &out,
    );

    // Stops Miniflare, and the workerd it starts, when the tests end: the wrapper's
    // stdin closes with this process, `read` returns, and the job's process group is
    // stopped. The same if the wrapper itself is stopped, as a timeout around the tests
    // does.
    let script = "set -m; node tests/miniflare.mjs \"$PWD\" \"$1\" \"$2\" & \
                  job=$!; trap 'kill -TERM -$job 2>/dev/null; exit' TERM INT HUP; \
                  read _; kill -TERM -$job 2>/dev/null; wait";
    let miniflare = Command::new("sh")
        // Port 0: Miniflare takes a free one, and says which.
        .args(["-c", script, "sh", "0"])
        .arg(&storage)
        .current_dir(&crate_dir)
        .stdin(Stdio::piped())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .expect("sh runs");
    // `tests/miniflare.mjs` prints `ready on <url>` once it listens.
    let deadline = Instant::now() + Duration::from_secs(60);
    let url = loop {
        let printed = std::fs::read_to_string(&log).unwrap_or_default();
        if let Some(url) = printed
            .lines()
            .find_map(|line| line.trim().strip_prefix("ready on "))
        {
            break url.trim_end_matches('/').to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "Miniflare did not say where it listens:\n{printed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    Worker {
        url,
        storage: Some(storage),
        log: Some(log),
        _miniflare: Some(miniflare),
    }
}

/// The header the test routes need, and its value: the admin token.
pub const TEST_TOKEN: &str = "X-Klenba-Test-Token";

/// Every request carries the test token. Requests that get no answer in time fail: a
/// case that panics inside the Worker never answers.
///
/// workerd closes a connection left idle for 5 seconds, and a request sent on it just
/// as it closes fails with no answer (`IncompleteMessage`, or a broken pipe). A test
/// can sit that long between requests, deriving keys while other tests run. So the
/// client drops idle connections well before then, and opens new ones.
pub fn client() -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(TEST_TOKEN, admin_token().parse().unwrap());
    reqwest::Client::builder()
        .default_headers(headers)
        .pool_idle_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap()
}

/// The API client for `base`, sending the test token with every request.
pub fn api_client(base: &str) -> klenba_client::api::Client {
    klenba_client::api::Client::with_http(base, client()).expect("a valid URL")
}

impl Worker {
    /// Whether this is a deployed Worker, rather than one under Miniflare.
    pub fn is_deployed(&self) -> bool {
        self._miniflare.is_none()
    }

    /// Everything the build and Miniflare have printed, panic messages included. Empty
    /// for a deployed Worker: `npx wrangler tail` shows its output.
    pub fn log(&self) -> String {
        let Some(log) = &self.log else {
            return String::new();
        };
        std::fs::read_to_string(log).unwrap_or_default()
    }

    /// The end of that output, for failure messages.
    pub fn log_tail(&self) -> String {
        if self.is_deployed() {
            return "(a deployed Worker: `npx wrangler tail --env cloudtest` shows its output)"
                .into();
        }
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

    /// Sends a request. `Err` when there is no answer in time.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> reqwest::Result<(u16, Value)> {
        let request = client().request(method, format!("{}{path}", self.url));
        fetch(match body {
            Some(body) => request.json(body),
            None => request,
        })
        .await
    }
}

/// Sends a request built with headers or a body of its own.
pub async fn fetch(request: reqwest::RequestBuilder) -> reqwest::Result<(u16, Value)> {
    Ok(answer(request.send().await?).await)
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

// ---- A test instance as a backend --------------------------------------------------------

/// A test instance of the Worker, as the shared API suite drives a backend: its own
/// Accounts object and clock, through the real admin routes.
pub struct OnWorker {
    pub worker: &'static Worker,
    pub instance: String,
}

impl OnWorker {
    pub async fn new() -> OnWorker {
        OnWorker {
            worker: worker().await,
            instance: namespace(),
        }
    }

    pub async fn admin(&self, method: reqwest::Method, path: &str, body: Value) -> (u16, Value) {
        self.admin_with(admin_token(), method, path, body).await
    }

    /// An admin route, sent with `token`.
    pub async fn admin_with(
        &self,
        token: String,
        method: reqwest::Method,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        let response = client()
            .request(method, format!("{}{path}", self.url()))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }
}

impl Backend for OnWorker {
    fn url(&self) -> String {
        format!("{}/__test/{}", self.worker.url, self.instance)
    }

    fn http(&self) -> reqwest::Client {
        client()
    }

    async fn try_invite(&self, username: &str) -> Result<String, String> {
        let body = json!({ "username": username });
        match self
            .admin(reqwest::Method::POST, "/v1/admin/invites", body)
            .await
        {
            (200, answer) => Ok(answer["code"].as_str().unwrap().to_owned()),
            (_, answer) => Err(answer["message"].as_str().unwrap_or_default().to_owned()),
        }
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) {
        let path = format!("/v1/admin/users/{username}/quota");
        let body = json!({ "quota_bytes": quota_bytes });
        let (status, answer) = self.admin(reqwest::Method::PUT, &path, body).await;
        assert_eq!(status, 204, "{answer}");
    }

    async fn set_disabled(&self, username: &str, disabled: bool) {
        let path = format!("/v1/admin/users/{username}/disabled");
        let body = json!({ "disabled": disabled });
        let (status, answer) = self.admin(reqwest::Method::PUT, &path, body).await;
        assert_eq!(status, 204, "{answer}");
    }

    async fn advance_clock(&self, seconds: i64) {
        let path = format!("/__test/{}/__clock", self.instance);
        let (status, answer) = self.worker.post(&path, json!({ "advance": seconds })).await;
        assert_eq!(status, 200, "{answer}");
    }

    async fn add_namespace(&self, namespace: NamespaceId, owner: UserId) {
        let path = format!("/__test/{}/__namespace", self.instance);
        let body = json!({ "namespace": namespace.to_hex(), "owner": owner.to_hex() });
        let (status, answer) = self.worker.post(&path, body).await;
        assert_eq!(status, 200, "{answer}");
    }

    async fn add_mount(&self, user: UserId, namespace: NamespaceId, path: &str) {
        let route = format!("/__test/{}/__mount", self.instance);
        let body = json!({ "user": user.to_hex(), "namespace": namespace.to_hex(), "path": path });
        let (status, answer) = self.worker.post(&route, body).await;
        assert_eq!(status, 200, "{answer}");
    }

    fn address_header(&self) -> &'static str {
        "CF-Connecting-IP"
    }

    /// Every file the Worker's objects keep their storage in, under Miniflare. A deployed
    /// Worker's cannot be read.
    fn stored_files(&self) -> Option<Vec<PathBuf>> {
        fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, files);
                } else {
                    files.push(path);
                }
            }
        }
        let storage = self.worker.storage.as_ref()?;
        let mut files = Vec::new();
        walk(&storage.join("do"), &mut files);
        Some(files)
    }
}

// ---- The home server as a backend ---------------------------------------------------------

/// The home server, as the shared suite drives it.
pub struct Home(pub TestServer);

impl Backend for Home {
    fn url(&self) -> String {
        self.0.url.clone()
    }

    async fn try_invite(&self, username: &str) -> Result<String, String> {
        klenba_server::admin::invite(&self.0.state.store, username, self.0.clock.now())
            .await
            .map(|(code, _)| code)
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) {
        klenba_server::admin::set_quota(&self.0.state.store, username, quota_bytes)
            .await
            .unwrap();
    }

    async fn set_disabled(&self, username: &str, disabled: bool) {
        klenba_server::admin::set_disabled(&self.0.state.store, username, disabled)
            .await
            .unwrap();
    }

    async fn advance_clock(&self, seconds: i64) {
        self.0.clock.advance(seconds);
    }

    /// Not needed: these tests do not run the stored-secrets case.
    fn stored_files(&self) -> Option<Vec<PathBuf>> {
        None
    }

    async fn add_namespace(&self, namespace: NamespaceId, owner: UserId) {
        let mut tx = self.0.state.store.write_accounts().await.unwrap();
        tx.insert_namespace(namespace, owner).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn add_mount(&self, user: UserId, namespace: NamespaceId, path: &str) {
        let mut tx = self.0.state.store.write_accounts().await.unwrap();
        tx.insert_mount(user, namespace, path).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn address_header(&self) -> &'static str {
        "X-Forwarded-For"
    }
}
