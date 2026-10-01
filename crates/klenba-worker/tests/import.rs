//! Moving a home server's data into the Worker (the `server-admin` spec, "Moving to
//! Cloudflare"): a home server in this process is exported, the file imported into the
//! Worker under Miniflare by `klenba admin import`'s code, and the home server's device
//! carries on against the Worker.
//!
//! The bytes are not moved by the import: on Cloudflare they are already in the bucket
//! under the same keys, which `klenba_rules::blob`'s key test covers.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::{namespace, worker};
use klenba_api_conformance::Backend;
use klenba_client::admin::Admin;
use klenba_client::api::Client;
use klenba_client::keystore::MemoryKeyStore;
use klenba_client::prompt::ScriptedPrompt;
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::export::{Export, ImportReport};
use klenba_protocol::{ChunkRef, Op, OpResult};
use klenba_server::store::{AccountStore, AccountTx};
use klenba_server::testing::TestServer;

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
}

/// The owner, at the terminal: answers only the admin token question.
fn owner() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
    ScriptedPrompt::new(|label, _| label.starts_with("Admin token").then(common::admin_token))
}

/// `klenba admin` for the Worker's test instance `base`, as the owner runs it.
async fn admin(base: &str) -> Admin {
    let tokens = Arc::new(MemoryKeyStore::default());
    Admin::connect(base, tokens, &mut owner()).await.unwrap()
}

/// The home server's export, written to a file as `klenba-server admin export` writes it.
async fn export(home: &Home, name: &str) -> (Export, PathBuf) {
    let secret = *home.0.state.secret;
    let export = klenba_server::admin::export(&home.0.state.store, &secret, 1_800_000_000)
        .await
        .unwrap();
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("export-{name}.json"));
    klenba_server::admin::write_export(&file, &export).unwrap();
    (export, file)
}

async fn report(base: &str) -> ImportReport {
    let client = Client::new(base).unwrap().with_token(common::admin_token());
    client.import_report().await.unwrap()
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

    let instance = namespace();
    let (export, file) = export(&home, &instance).await;
    let base = format!("{}/__test/{instance}", w.url);
    let admin = admin(&base).await;
    let mut prompt = owner();
    admin.import(&file, &mut prompt).await.unwrap();
    let said = prompt.transcript();
    assert_eq!(
        prompt.said[0],
        format!("Importing 1 user, 2 invites, 2 devices and 1 namespace into {base}.")
    );
    assert_eq!(prompt.said[1], "Accounts: imported.", "{said}");
    assert_eq!(prompt.said[2], format!("Namespace 1/1 ({ns}): imported."));
    assert!(prompt.said[3].starts_with("Accounts: "), "{said}");
    assert!(prompt.said[3].ends_with(", as in the file."), "{said}");
    assert!(
        prompt.said[4].starts_with(&format!("Namespace {ns}: sequence value 2, ")),
        "{said}"
    );
    assert!(
        prompt.said[4].ends_with("1 entry, 2 revisions and 1 chunk, as in the file."),
        "{said}"
    );
    assert!(
        prompt.said[5].starts_with("Everything in the file is there."),
        "{said}"
    );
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

    // Run again: everything is already there, and still agrees.
    let mut again = owner();
    admin.import(&file, &mut again).await.unwrap();
    assert_eq!(again.said[1], "Accounts: already there.");
    assert_eq!(
        again.said[2],
        format!("Namespace 1/1 ({ns}): already there.")
    );
    assert!(again.said[5].starts_with("Everything in the file is there."));
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn an_import_over_other_accounts_is_refused() {
    let w = worker().await;
    let instance = namespace();
    let base = format!("{}/__test/{instance}", w.url);
    let admin = admin(&base).await;
    admin.invite("dora", &mut owner()).await.unwrap();
    let before = report(&base).await;

    let home = Home(TestServer::start().await);
    home.signup("bob", "pw").await;
    let (_, file) = export(&home, &instance).await;
    let refused = admin.import(&file, &mut owner()).await.unwrap_err();
    assert!(
        refused.to_string().contains("already holds other accounts"),
        "{refused}"
    );
    assert_eq!(report(&base).await, before, "nothing changed");
}
