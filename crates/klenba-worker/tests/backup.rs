//! The Worker's backups (the `server-admin` spec, "Backups on Cloudflare" and "Restoring
//! on Cloudflare") under Miniflare. Each test instance backs up its own Accounts object,
//! and the namespaces it names, under `backups/<instance>/` in the shared bucket.

mod common;

use std::sync::Arc;

use common::OnWorker;
use klenba_api_conformance::{Account, Backend};
use klenba_client::admin::Admin;
use klenba_client::api::Client;
use klenba_client::keystore::MemoryKeyStore;
use klenba_client::prompt::ScriptedPrompt;
use klenba_core::backup::format;
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag};
use klenba_protocol::export::{AccountsImport, Export, NamespaceExport, NamespaceReport};
use klenba_protocol::{AdminBackupsResponse, ChunkRef, Op, OpResult};
use serde_json::Value;

const HOUR: i64 = 60 * 60;

/// Bob, with a file committed and then changed: one chunk, one entry, two revisions.
async fn bob_with_a_file(server: &OnWorker) -> Account {
    with_a_file(server, "bob").await
}

/// `username`, with a file committed and then changed.
async fn with_a_file(server: &OnWorker, username: &str) -> Account {
    let account = server.signup(username, "pw").await;
    let (id, envelope) = account.encrypt_file(b"a file worth backing up").remove(0);
    let len = envelope.len() as u32;
    let ns = account.namespace_id;
    account.client.upload_chunk(ns, id, envelope).await.unwrap();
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
        let results = account.client.commit(ns, vec![op]).await.unwrap();
        assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
    }
    account
}

/// The instance's admin routes, signed in with the admin token.
fn admin_client(server: &OnWorker) -> Client {
    Client::new(server.url())
        .unwrap()
        .with_token(common::admin_token())
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_export_calls_answer_what_the_report_counts() {
    let server = OnWorker::new().await;
    let bob = bob_with_a_file(&server).await;
    server.invite("carol").await;

    let path = format!("/__test/{}/__export", server.instance);
    let (status, accounts) = server.worker.get(&path).await;
    assert_eq!(status, 200, "{accounts}");
    let accounts: AccountsImport = serde_json::from_value(accounts).unwrap();
    let path = format!("/ns/{}/export", bob.namespace_id);
    let (status, namespace) = server.worker.get(&path).await;
    assert_eq!(status, 200, "{namespace}");
    let namespace: NamespaceExport = serde_json::from_value(namespace).unwrap();

    let report = admin_client(&server).import_report().await.unwrap();
    let rows = &accounts.accounts;
    assert_eq!(
        (report.users, report.invites, report.devices),
        (
            rows.users.len() as u64,
            rows.invites.len() as u64,
            rows.devices.len() as u64
        )
    );
    assert_eq!(
        report.namespaces,
        vec![NamespaceReport {
            id: bob.namespace_id,
            seq: namespace.seq,
            usage_bytes: namespace.usage_bytes,
            entries: namespace.entries.len() as u64,
            revisions: namespace.revisions.len() as u64,
            chunks: namespace.chunks.len() as u64,
        }]
    );
    assert_eq!(rows.owners[0].namespace, bob.namespace_id);
    assert_eq!(
        (
            namespace.seq,
            namespace.entries.len(),
            namespace.revisions.len()
        ),
        (2, 1, 2)
    );
    assert_ne!(accounts.secret, [0; 32], "the server secret comes too");
}

/// Runs the instance's hourly backup check: the name of the backup it took, if any.
async fn hourly_check(server: &OnWorker) -> Option<String> {
    let path = format!("/__test/{}/__backup_check", server.instance);
    let (status, answer) = server.worker.get(&path).await;
    assert_eq!(status, 200, "{answer}");
    answer["took"].as_str().map(str::to_owned)
}

/// The instance's backups, as the admin route lists them.
async fn listed(server: &OnWorker) -> AdminBackupsResponse {
    let (status, answer) = server
        .admin(reqwest::Method::GET, "/v1/admin/backups", Value::Null)
        .await;
    assert_eq!(status, 200, "{answer}");
    serde_json::from_value(answer).unwrap()
}

/// The bytes of an object in the bucket, if it is there.
async fn object(server: &OnWorker, key: &str) -> Option<Vec<u8>> {
    let url = format!("{}/__conformance/bucket/{key}", server.worker.url);
    let response = common::client().get(url).send().await.unwrap();
    match response.status().as_u16() {
        200 => Some(response.bytes().await.unwrap().to_vec()),
        404 => None,
        status => panic!("{status} for {key}"),
    }
}

/// Puts an object in the bucket, as something else sharing it would.
async fn plant(server: &OnWorker, key: &str, bytes: Vec<u8>) {
    let url = format!("{}/__conformance/bucket/{key}", server.worker.url);
    let response = common::client().put(url).body(bytes).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200, "{key}");
}

fn backup_key(server: &OnWorker, name: &str) -> String {
    format!("backups/{}/{name}.klenba-worker-backup", server.instance)
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_backup_a_day_seven_kept_and_the_home_servers_left_alone() {
    let server = OnWorker::new().await;
    bob_with_a_file(&server).await;
    let home = format!("backups/{}/20260901T030000Z.klenba-backup", server.instance);
    plant(&server, &home, b"the home server's".to_vec()).await;

    let first = hourly_check(&server)
        .await
        .expect("none yet: the first check takes one");
    server.advance_clock(23 * HOUR).await;
    assert_eq!(hourly_check(&server).await, None, "23 hours later");
    server.advance_clock(2 * HOUR).await;
    let second = hourly_check(&server)
        .await
        .expect("25 hours later, one is due");
    assert!(second > first, "{second} after {first}");
    for _ in 0..6 {
        server.advance_clock(25 * HOUR).await;
        hourly_check(&server).await.expect("a day later");
    }

    let backups = listed(&server).await.backups;
    assert_eq!(backups.len(), 7, "eight taken, seven kept");
    assert!(
        backups.windows(2).all(|w| w[0].name > w[1].name),
        "newest first"
    );
    assert_eq!(backups[6].name, second, "the oldest went");
    assert_eq!(object(&server, &backup_key(&server, &first)).await, None);
    assert_eq!(
        object(&server, &home).await.as_deref(),
        Some(&b"the home server's"[..]),
        "the home server's backup is not the Worker's to remove"
    );
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_backup_holds_the_instance_and_reveals_nothing_without_the_key() {
    let server = OnWorker::new().await;
    let alexandra = with_a_file(&server, "alexandra").await;
    server.invite("bartholomew").await;
    let name = hourly_check(&server)
        .await
        .expect("the first check takes one");
    let sealed = object(&server, &backup_key(&server, &name))
        .await
        .expect("stored under its name");
    assert_eq!(listed(&server).await.backups[0].size, sealed.len() as u64);

    for word in ["alexandra", "bartholomew", "username"] {
        let found = sealed.windows(word.len()).any(|w| w == word.as_bytes());
        assert!(!found, "{word} is readable in the backup");
    }

    let opened = format::open(&common::backup_key(), &name, format::WORKER, &sealed).unwrap();
    let export: Export = serde_json::from_slice(&opened.contents).unwrap();
    assert_eq!(export.exported_at, opened.taken_at);
    let path = format!("/__test/{}/__export", server.instance);
    let accounts: AccountsImport =
        serde_json::from_value(server.worker.get(&path).await.1).unwrap();
    assert_eq!(export.accounts, accounts.accounts);
    assert_eq!(export.secret, accounts.secret);
    let path = format!("/ns/{}/export", alexandra.namespace_id);
    let namespace: NamespaceExport =
        serde_json::from_value(server.worker.get(&path).await.1).unwrap();
    assert_eq!(export.namespaces, vec![namespace]);
}

/// The owner, at the terminal: answers only the admin token question.
fn owner() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
    ScriptedPrompt::new(|label, _| label.starts_with("Admin token").then(common::admin_token))
}

/// `klenba admin` for the instance, as the owner runs it.
async fn klenba_admin(server: &OnWorker) -> Admin {
    let tokens = Arc::new(MemoryKeyStore::default());
    Admin::connect(&server.url(), tokens, &mut owner())
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn klenba_admin_backup_takes_one_at_once() {
    let server = OnWorker::new().await;
    bob_with_a_file(&server).await;
    let admin = klenba_admin(&server).await;
    let mut prompt = owner();
    admin.backup(&mut prompt).await.unwrap();
    let name = prompt.said.last().unwrap().clone();
    let backups = admin_client(&server).admin_backups().await.unwrap();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        backups[0].name, name,
        "it prints the name of the backup it took"
    );

    // On demand, whether or not one is due: one more, a minute later.
    server.advance_clock(60).await;
    admin.backup(&mut owner()).await.unwrap();
    assert_eq!(
        admin_client(&server).admin_backups().await.unwrap().len(),
        2
    );
}
