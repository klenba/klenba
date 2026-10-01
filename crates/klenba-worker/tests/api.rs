//! The shared API suite (`klenba-api-conformance`) against the Worker under
//! `wrangler dev --env test`: the same cases the home server passes.
//!
//! Each case is its own test instance (`/__test/<instance>`), with its own Accounts
//! object and clock, and goes through the real admin routes with the test environment's
//! admin token. Ignored unless asked for, as the other Worker tests are.

mod common;

use std::path::{Path, PathBuf};

use common::{Worker, worker};
use klenba_api_conformance::Backend;
use klenba_core::{NamespaceId, UserId};
use serde_json::{Value, json};

/// As `wrangler.toml`'s test environment sets it.
const ADMIN_TOKEN: &str = "test-admin-token";

struct OnWorker {
    worker: &'static Worker,
    instance: String,
}

impl OnWorker {
    async fn new() -> OnWorker {
        OnWorker {
            worker: worker().await,
            instance: common::namespace(),
        }
    }

    async fn admin(&self, method: reqwest::Method, path: &str, body: Value) -> (u16, Value) {
        let response = common::client()
            .request(method, format!("{}{path}", self.url()))
            .bearer_auth(ADMIN_TOKEN)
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

    /// Every file `wrangler dev` keeps Durable Object storage in.
    fn stored_files(&self) -> Vec<PathBuf> {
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
        let mut files = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join(".wrangler/state/v3/do"),
            &mut files,
        );
        files
    }
}

klenba_api_conformance::api_conformance!(
    OnWorker::new(),
    #[ignore = "needs Node.js (npx) and worker-build: run with --ignored"]
);
