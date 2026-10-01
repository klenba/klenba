//! Moving a home server's data into the Worker (the `server-admin` spec, "Moving to
//! Cloudflare"): a home server in this process is exported, the file imported into the
//! Worker under Miniflare, and the home server's device carries on against the Worker.
//!
//! The bytes are not moved by the import: on Cloudflare they are already in the bucket
//! under the same keys, which `klenba_rules::blob`'s key test covers.

mod common;

use std::path::PathBuf;

use common::{namespace, worker};
use klenba_api_conformance::Backend;
use klenba_client::api::Client;
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::export::{AccountsImport, Export, ImportReport};
use klenba_protocol::{ChunkRef, Op, OpResult};
use klenba_server::store::{AccountStore, AccountTx};
use klenba_server::testing::TestServer;
use serde_json::{Value, json};

/// As `tests/miniflare.mjs` sets it.
const ADMIN_TOKEN: &str = "test-admin-token";

/// The home server, as the shared suite drives it.
struct Home(TestServer);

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

    fn stored_files(&self) -> Vec<PathBuf> {
        Vec::new()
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
}

/// An admin request to the Worker's test instance `base`.
async fn admin(method: reqwest::Method, url: String, body: Option<Value>) -> (u16, Value) {
    let mut request = common::client()
        .request(method, url)
        .bearer_auth(ADMIN_TOKEN);
    if let Some(body) = body {
        request = request.json(&body);
    }
    common::fetch(request).await.unwrap()
}

/// Sends the file's accounts, then each namespace, as `klenba admin import` does, and
/// returns what each part did.
async fn import(base: &str, export: &Export) -> Vec<(u16, Value)> {
    let accounts = AccountsImport {
        secret: export.secret,
        accounts: export.accounts.clone(),
    };
    let mut done = vec![
        admin(
            reqwest::Method::POST,
            format!("{base}/v1/admin/import/accounts"),
            Some(serde_json::to_value(accounts).unwrap()),
        )
        .await,
    ];
    for ns in &export.namespaces {
        done.push(
            admin(
                reqwest::Method::POST,
                format!("{base}/v1/admin/import/namespace/{}", ns.id),
                Some(serde_json::to_value(ns).unwrap()),
            )
            .await,
        );
    }
    done
}

async fn report(base: &str) -> ImportReport {
    let (status, report) = admin(
        reqwest::Method::GET,
        format!("{base}/v1/admin/import/report"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{report}");
    serde_json::from_value(report).unwrap()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_home_servers_device_carries_on_against_the_worker() {
    let w = worker().await;
    let home = Home(TestServer::start().await);
    let bob = home.signup("bob", "pw").await;
    home.login(&bob, "desktop").await;
    home.invite("carol").await;
    let (id, envelope) = bob
        .encrypt_file(b"a file that moves to Cloudflare")
        .remove(0);
    let len = envelope.len() as u32;
    let ns = bob.namespace_id;
    bob.client.upload_chunk(ns, id, envelope).await.unwrap();
    let entry = EntryId::random();
    let create = Op::Create {
        entry_id: entry,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([7; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: vec![ChunkRef { id, len }],
    };
    let update = Op::Update {
        entry_id: entry,
        base_rev: 1,
        kind: EntryKind::File,
        encrypted_metadata: vec![4, 5, 6],
        chunks: vec![ChunkRef { id, len }],
    };
    for op in [create, update] {
        let results = bob.client.commit(ns, vec![op]).await.unwrap();
        assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
    }

    let secret = *home.0.state.secret;
    let export = klenba_server::admin::export(&home.0.state.store, &secret, 1_800_000_000)
        .await
        .unwrap();
    let base = format!("{}/__test/{}", w.url, namespace());
    for (status, done) in import(&base, &export).await {
        assert_eq!((status, &done), (200, &json!("imported")), "{done}");
    }
    assert_eq!(report(&base).await, export.expected_report());

    // Bob's first device, still signed in, against the Worker.
    let on_worker = Client::new(&base)
        .unwrap()
        .with_token(&bob.session.device_token);
    assert_eq!(on_worker.account().await.unwrap().username, "bob");
    let feed = |c: Client| async move {
        let changes = c.changes(ns, 0, None).await.unwrap();
        let revisions = c.revisions(ns, 0, None).await.unwrap();
        (
            serde_json::to_value(changes).unwrap(),
            serde_json::to_value(revisions).unwrap(),
        )
    };
    assert_eq!(
        feed(on_worker.clone()).await,
        feed(bob.client.clone()).await
    );
    let after_first = on_worker.changes(ns, 1, None).await.unwrap();
    assert_eq!(after_first.entries.len(), 1, "the cursor carries on");
    assert_eq!(
        on_worker.missing_chunks(ns, &[id]).await.unwrap(),
        vec![],
        "the chunk is recorded"
    );
    assert_eq!(
        serde_json::to_value(on_worker.devices().await.unwrap()).unwrap(),
        serde_json::to_value(bob.client.devices().await.unwrap()).unwrap()
    );

    // Run again: everything is already there.
    for (status, done) in import(&base, &export).await {
        assert_eq!((status, &done), (200, &json!("already_there")), "{done}");
    }
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_import_over_other_accounts_is_refused() {
    let w = worker().await;
    let base = format!("{}/__test/{}", w.url, namespace());
    let (status, invite) = admin(
        reqwest::Method::POST,
        format!("{base}/v1/admin/invites"),
        Some(json!({ "username": "dora" })),
    )
    .await;
    assert_eq!(status, 200, "{invite}");
    let before = report(&base).await;

    let home = Home(TestServer::start().await);
    home.signup("bob", "pw").await;
    let secret = *home.0.state.secret;
    let export = klenba_server::admin::export(&home.0.state.store, &secret, 1_800_000_000)
        .await
        .unwrap();
    let accounts = AccountsImport {
        secret: export.secret,
        accounts: export.accounts,
    };
    let (status, refused) = admin(
        reqwest::Method::POST,
        format!("{base}/v1/admin/import/accounts"),
        Some(serde_json::to_value(accounts).unwrap()),
    )
    .await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(report(&base).await, before, "nothing changed");
}
