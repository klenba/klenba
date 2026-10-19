//! The Worker's backups (the `server-admin` spec, "Backups on Cloudflare" and "Restoring
//! on Cloudflare") under Miniflare. Each test instance backs up its own Accounts object,
//! and the namespaces it names, under `backups/<instance>/` in the shared bucket.

mod common;

use std::sync::Arc;

use common::{Home, OnWorker};
use klenba_api_conformance::{Account, Backend};
use klenba_client::admin::Admin;
use klenba_client::api::Client;
use klenba_client::keystore::MemoryKeyStore;
use klenba_client::prompt::ScriptedPrompt;
use klenba_core::backup::format::{self, Opener};
use klenba_core::backup::{BackupKey, name};
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId};
use klenba_protocol::export::{
    AccountsImport, BackupCheck, BackupManifest, BackupPage, Export, ImportReport, NamespaceExport,
    NamespaceReport, Restored,
};
use klenba_protocol::limits::MAX_ENCRYPTED_METADATA;
use klenba_protocol::{AdminBackupsResponse, ChunkRef, Op, OpResult};
use klenba_server::testing::TestServer;
use klenba_worker::backup::Contents;
use serde_json::Value;

const HOUR: i64 = 60 * 60;

/// Bob, with a file committed and then changed: one chunk, one entry, two revisions.
async fn bob_with_a_file(server: &OnWorker) -> Account {
    with_a_file(server, "bob").await
}

/// `username`, with a file committed and then changed.
async fn with_a_file<B: Backend>(server: &B, username: &str) -> Account {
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
    Client::with_http(server.url(), common::client())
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
    hourly_check_with(server, "").await.map(|(name, _)| name)
}

/// The hourly check with `query` setting its page and part sizes: the name and size of
/// the backup it took, if any.
async fn hourly_check_with(server: &OnWorker, query: &str) -> Option<(String, u64)> {
    let path = format!("/__test/{}/__backup_check{query}", server.instance);
    let (status, answer) = server.worker.get(&path).await;
    assert_eq!(status, 200, "{answer}\n{}", server.worker.log_tail());
    let name = answer["took"].as_str()?.to_owned();
    Some((name, answer["size"].as_u64().unwrap()))
}

/// A streamed backup called `name`, opened with the test key: its manifest, and each
/// page with the namespace it is of, in order.
fn open_backup(name: &str, object: &[u8]) -> (BackupManifest, Vec<(NamespaceId, BackupPage)>) {
    let key = common::backup_key();
    let mut opener = Opener::new(&key, name, format::STREAM, object).unwrap();
    let mut rest = &object[format::STREAM_HEADER_LEN..];
    let (mut manifest, mut pages, mut ended) = (None, Vec::new(), false);
    while let Some((used, segment)) = opener.next(rest).unwrap() {
        match Contents::parse(&segment.contents).expect("a segment of a known kind") {
            Contents::Manifest(json) => {
                assert!(manifest.is_none() && pages.is_empty(), "the manifest first");
                manifest = Some(serde_json::from_slice(json).unwrap());
            }
            Contents::Page(id, json) => pages.push((id, serde_json::from_slice(json).unwrap())),
            Contents::End => {
                assert!(segment.last, "the end is last");
                ended = true;
            }
        }
        rest = &rest[used..];
    }
    assert!(rest.is_empty() && ended, "the whole backup, to its end");
    opener.end().unwrap();
    (manifest.expect("a manifest"), pages)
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

    let (manifest, pages) = open_backup(&name, &sealed);
    assert_eq!(Some(manifest.exported_at), name::time_of(&name));
    let path = format!("/__test/{}/__export", server.instance);
    let accounts: AccountsImport =
        serde_json::from_value(server.worker.get(&path).await.1).unwrap();
    assert_eq!(manifest.accounts, accounts.accounts);
    assert_eq!(manifest.secret, accounts.secret);
    let namespace = namespace_export(&server, alexandra.namespace_id).await;
    assert_eq!(
        manifest.namespaces,
        vec![NamespaceReport {
            id: namespace.id,
            seq: namespace.seq,
            usage_bytes: namespace.usage_bytes,
            entries: namespace.entries.len() as u64,
            revisions: namespace.revisions.len() as u64,
            chunks: namespace.chunks.len() as u64,
        }]
    );
    assert!(pages.iter().all(|(id, _)| *id == namespace.id));
    let revisions: Vec<_> = pages
        .iter()
        .flat_map(|(_, p)| p.revisions.clone())
        .collect();
    assert_eq!(revisions, namespace.revisions);
    let chunks: Vec<_> = pages.iter().flat_map(|(_, p)| p.chunks.clone()).collect();
    assert_eq!(chunks, namespace.chunks);
}

async fn namespace_export(server: &OnWorker, id: NamespaceId) -> NamespaceExport {
    let (status, export) = server.worker.get(&format!("/ns/{id}/export")).await;
    assert_eq!(status, 200, "{export}");
    serde_json::from_value(export).unwrap()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_big_namespace_backs_up_in_many_pages_and_parts() {
    let server = OnWorker::new().await;
    let ida = server.signup("ida", "pw").await;
    let ns = ida.namespace_id;
    // 1,000 files, each with the most metadata there can be: more than one 5 MiB part.
    let ops: Vec<Op> = (0..1000u32)
        .map(|n| {
            let mut tag = [0u8; 32];
            tag[..4].copy_from_slice(&n.to_be_bytes());
            Op::Create {
                entry_id: EntryId::random(),
                parent_id: EntryId::ROOT,
                kind: EntryKind::File,
                name_tag: NameTag::from_bytes(tag),
                encrypted_metadata: vec![(n % 251) as u8; MAX_ENCRYPTED_METADATA],
                chunks: vec![],
            }
        })
        .collect();
    let results = ida.client.commit(ns, ops).await.unwrap();
    assert!(results.iter().all(|r| matches!(r, OpResult::Ok { .. })));

    let query = format!("?revisions=37&part={}", 5 * 1024 * 1024);
    let (name, size) = hourly_check_with(&server, &query).await.expect("one taken");
    assert!(size > 5 * 1024 * 1024, "{size} bytes: more than one part");
    let sealed = object(&server, &backup_key(&server, &name)).await.unwrap();
    assert_eq!(sealed.len() as u64, size);

    let (manifest, pages) = open_backup(&name, &sealed);
    assert_eq!(manifest.namespaces[0].revisions, 1000);
    assert_eq!(pages.len(), 28, "1,000 revisions, 37 to a page");
    assert!(pages.iter().all(|(_, p)| p.revisions.len() <= 37));
    let revisions: Vec<_> = pages
        .iter()
        .flat_map(|(_, p)| p.revisions.clone())
        .collect();
    assert_eq!(
        revisions,
        namespace_export(&server, ns).await.revisions,
        "every revision once, in order"
    );
}

/// The owner, at the terminal: answers only the admin token question.
fn owner() -> ScriptedPrompt<impl FnMut(&str, &[String]) -> Option<String>> {
    ScriptedPrompt::new(|label, _| label.starts_with("Admin token").then(common::admin_token))
}

/// `klenba admin` for the instance, as the owner runs it.
async fn klenba_admin(server: &OnWorker) -> Admin {
    let tokens = Arc::new(MemoryKeyStore::default());
    Admin::connect_with(common::api_client(&server.url()), tokens, &mut owner())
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

/// When the planted backups were taken: 2027-01-15 08:00:00 UTC.
const TAKEN_AT: i64 = 1_800_000_000;

/// A home server with Bob and a file, its export sealed as a Worker backup with `key`,
/// and planted among `server`'s backups. Answers the home server, Bob, the export and
/// the backup's name.
async fn plant_a_backup(server: &OnWorker, key: &BackupKey) -> (Home, Account, Export, String) {
    let home = Home(TestServer::start().await);
    let bob = with_a_file(&home, "bob").await;
    let secret = *home.0.state.secret;
    let export = klenba_server::admin::export(&home.0.state.store, &secret, TAKEN_AT)
        .await
        .unwrap();
    let name = name::for_time(TAKEN_AT);
    let json = serde_json::to_vec(&export).unwrap();
    let sealed = format::seal(key, &name, format::WORKER, TAKEN_AT, &json);
    plant(server, &backup_key(server, &name), sealed).await;
    (home, bob, export, name)
}

/// Checks or restores the backup called `name`, through the admin route.
async fn on_backup(server: &OnWorker, name: &str, what: &str) -> (u16, Value) {
    let path = format!("/v1/admin/backups/{name}/{what}");
    server
        .admin(reqwest::Method::POST, &path, Value::Null)
        .await
}

async fn report(server: &OnWorker) -> ImportReport {
    admin_client(server).import_report().await.unwrap()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_backup_is_checked_then_restored_into_an_empty_worker() {
    let server = OnWorker::new().await;
    let (_home, bob, export, name) = plant_a_backup(&server, &common::backup_key()).await;
    let empty = report(&server).await;

    let (status, check) = on_backup(&server, &name, "check").await;
    assert_eq!(status, 200, "{check}");
    let check: BackupCheck = serde_json::from_value(check).unwrap();
    assert_eq!(check.taken_at, TAKEN_AT);
    assert_eq!(check.holds, export.expected_report());
    assert_eq!(check.refused, None, "this server is empty");
    assert!(!check.already_there);
    assert_eq!(report(&server).await, empty, "checking changes nothing");

    let (status, restored) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 200, "{restored}");
    let restored: Restored = serde_json::from_value(restored).unwrap();
    assert_eq!(restored.taken_at, TAKEN_AT);
    assert_eq!(restored.backup, export.expected_report());
    assert_eq!(
        restored.server, restored.backup,
        "the server reports what the backup holds"
    );

    // Bob's device, signed in before the backup, carries on, with the same feed.
    let on_worker = Client::with_http(server.url(), common::client())
        .unwrap()
        .with_token(&bob.session.device_token);
    assert_eq!(on_worker.account().await.unwrap().username, "bob");
    let ns = bob.namespace_id;
    let feed = |c: Client| async move {
        let changes = c.changes(ns, 0, None).await.unwrap();
        serde_json::to_value(changes).unwrap()
    };
    assert_eq!(feed(on_worker).await, feed(bob.client.clone()).await);

    // Run again, as after an interruption: everything is already there.
    let (status, again) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 200, "{again}");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_restore_is_refused_over_other_data_or_with_another_key() {
    // A server that already has a user.
    let server = OnWorker::new().await;
    server.signup("dora", "pw").await;
    let (_home, _bob, _export, name) = plant_a_backup(&server, &common::backup_key()).await;
    let before = report(&server).await;
    let (status, refused) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 400, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("already holds other accounts"),
        "{refused}"
    );
    let (status, check) = on_backup(&server, &name, "check").await;
    assert_eq!(status, 200, "{check}");
    let check: BackupCheck = serde_json::from_value(check).unwrap();
    assert!(
        check
            .refused
            .unwrap()
            .contains("already holds other accounts")
    );
    assert_eq!(report(&server).await, before, "nothing changed");

    // A backup sealed with another key, on an empty server.
    let empty = OnWorker::new().await;
    let (_home, _bob, _export, name) = plant_a_backup(&empty, &BackupKey::random()).await;
    let before = report(&empty).await;
    for what in ["check", "restore"] {
        let (status, refused) = on_backup(&empty, &name, what).await;
        assert_eq!(status, 400, "{what}: {refused}");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("cannot be read with this backup key"),
            "{what}: {refused}"
        );
    }
    assert_eq!(report(&empty).await, before, "nothing changed");

    // And one that is not there.
    let (status, missing) = on_backup(&empty, "20200101T000000Z", "restore").await;
    assert_eq!(status, 404, "{missing}");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn klenba_admin_restore_backup_lists_checks_and_restores() {
    let server = OnWorker::new().await;
    let (_home, bob, _export, name) = plant_a_backup(&server, &common::backup_key()).await;
    let admin = klenba_admin(&server).await;

    let mut listing = owner();
    admin.backups(&mut listing).await.unwrap();
    assert_eq!(listing.said.len(), 1, "{}", listing.transcript());
    assert!(listing.said[0].starts_with(&format!("{name}  taken ")));

    let mut check = owner();
    admin.check_backup(&name, &mut check).await.unwrap();
    let said = check.transcript();
    assert!(
        said.contains("opens with this server's backup key. It holds 1 user, 1 invite, 1 device and 1 namespace."),
        "{said}"
    );
    assert!(
        said.ends_with("This server is empty: the backup can be restored here."),
        "{said}"
    );

    // Named with its extension, as it appears in the bucket.
    let mut restore = owner();
    let file = format!("{name}.klenba-worker-backup");
    admin.restore_backup(&file, &mut restore).await.unwrap();
    let said = restore.transcript();
    assert!(
        said.contains("Accounts: 1 user, 1 invite and 1 device, as in the backup."),
        "{said}"
    );
    assert!(
        said.contains(&format!("Restored the backup {name}, taken ")),
        "{said}"
    );
    assert!(said.ends_with("until then it can miss changes."), "{said}");
    let on_worker = Client::with_http(server.url(), common::client())
        .unwrap()
        .with_token(&bob.session.device_token);
    assert_eq!(on_worker.account().await.unwrap().username, "bob");

    // Checked again now, as just after a backup is taken: nothing would change.
    let mut check = owner();
    admin.check_backup(&name, &mut check).await.unwrap();
    assert!(
        check.transcript().ends_with(
            "already holds exactly what the backup does: restoring it here would change nothing."
        ),
        "{}",
        check.transcript()
    );

    // On a server that holds data, a check says a restore would be refused, and a
    // restore is, saying why.
    let other = OnWorker::new().await;
    let (_home, _bob, _export, name) = plant_a_backup(&other, &common::backup_key()).await;
    other.signup("dora", "pw").await;
    let admin = klenba_admin(&other).await;
    let mut check = owner();
    admin.check_backup(&name, &mut check).await.unwrap();
    assert!(
        check
            .transcript()
            .contains("Restoring it here would be refused")
    );
    let refused = admin.restore_backup(&name, &mut owner()).await.unwrap_err();
    assert!(
        refused.to_string().contains("already holds other accounts"),
        "{refused}"
    );
}

// ---- Streamed backups (version 3) ------------------------------------------------------

/// A home server's export as a streamed backup's segments, one revision to a page: the
/// manifest, the pages, and the end, each sealed with `key` as the backup called `name`.
fn stream_of(export: &Export, key: &BackupKey, name: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut namespaces = Vec::new();
    let mut pages = Vec::new();
    for ns in &export.namespaces {
        let committed: Vec<_> = ns.chunks.iter().filter(|c| c.referenced).collect();
        namespaces.push(NamespaceReport {
            id: ns.id,
            seq: ns.seq,
            usage_bytes: committed.iter().map(|c| c.size).sum(),
            entries: ns.entries.len() as u64,
            revisions: ns.revisions.len() as u64,
            chunks: committed.len() as u64,
        });
        for revision in &ns.revisions {
            let chunks = committed
                .iter()
                .filter(|c| revision.chunks.iter().any(|r| r.id == c.id))
                .map(|c| (*c).clone())
                .collect();
            let page = BackupPage {
                revisions: vec![revision.clone()],
                chunks,
            };
            pages.push(Contents::Page(ns.id, &serde_json::to_vec(&page).unwrap()).to_bytes());
        }
    }
    let manifest = BackupManifest {
        version: export.version,
        exported_at: export.exported_at,
        secret: export.secret,
        accounts: export.accounts.clone(),
        namespaces,
    };
    let json = serde_json::to_vec(&manifest).unwrap();
    let (mut sealer, header) = format::Sealer::new(key, name, format::STREAM, export.exported_at);
    let mut segments = vec![
        sealer
            .segment(&Contents::Manifest(&json).to_bytes())
            .unwrap(),
    ];
    segments.extend(pages.iter().map(|p| sealer.segment(p).unwrap()));
    segments.push(sealer.finish(&Contents::End.to_bytes()).unwrap());
    (header, segments)
}

fn joined(header: &[u8], segments: &[Vec<u8>]) -> Vec<u8> {
    let mut object = header.to_vec();
    segments.iter().for_each(|s| object.extend_from_slice(s));
    object
}

/// A home server with Bob and a file changed once, its export sealed as a streamed
/// backup with `key` and planted among `server`'s backups. Answers the home server, Bob,
/// the export, the backup's name and its segments.
async fn plant_a_stream(
    server: &OnWorker,
    key: &BackupKey,
) -> (Home, Account, Export, String, (Vec<u8>, Vec<Vec<u8>>)) {
    let home = Home(TestServer::start().await);
    let bob = with_a_file(&home, "bob").await;
    let secret = *home.0.state.secret;
    let export = klenba_server::admin::export(&home.0.state.store, &secret, TAKEN_AT)
        .await
        .unwrap();
    let name = name::for_time(TAKEN_AT);
    let stream = stream_of(&export, key, &name);
    plant(
        server,
        &backup_key(server, &name),
        joined(&stream.0, &stream.1),
    )
    .await;
    (home, bob, export, name, stream)
}

/// What the backup's manifest says the server should hold after restoring it.
fn stream_report(export: &Export) -> ImportReport {
    let mut report = export.expected_report();
    for (r, ns) in report.namespaces.iter_mut().zip(&export.namespaces) {
        let committed = ns.chunks.iter().filter(|c| c.referenced);
        r.chunks = committed.clone().count() as u64;
        r.usage_bytes = committed.map(|c| c.size).sum();
    }
    report
}

/// Bob's device on the Worker: whether it is signed in there.
async fn signed_in(server: &OnWorker, bob: &Account) -> bool {
    let on_worker = Client::with_http(server.url(), common::client())
        .unwrap()
        .with_token(&bob.session.device_token);
    on_worker.account().await.is_ok()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_streamed_backup_is_checked_then_restored_into_an_empty_worker() {
    let server = OnWorker::new().await;
    let (_home, bob, export, name, _) = plant_a_stream(&server, &common::backup_key()).await;
    assert!(
        export.namespaces[0].revisions.len() >= 2,
        "more than one page"
    );
    let empty = report(&server).await;

    let (status, check) = on_backup(&server, &name, "check").await;
    assert_eq!(status, 200, "{check}");
    let check: BackupCheck = serde_json::from_value(check).unwrap();
    assert_eq!(check.taken_at, TAKEN_AT);
    assert_eq!(check.holds, stream_report(&export));
    assert_eq!((check.refused, check.already_there), (None, false));
    assert_eq!(report(&server).await, empty, "checking changes nothing");

    let (status, restored) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 200, "{restored}");
    let restored: Restored = serde_json::from_value(restored).unwrap();
    assert_eq!(restored.taken_at, TAKEN_AT);
    assert_eq!(restored.backup, stream_report(&export));
    assert_eq!(restored.server, restored.backup);

    // Bob's device, signed in before the backup, carries on, with the same feeds.
    assert!(signed_in(&server, &bob).await);
    let on_worker = Client::with_http(server.url(), common::client())
        .unwrap()
        .with_token(&bob.session.device_token);
    let ns = bob.namespace_id;
    let feed = |c: Client| async move {
        let changes = c.changes(ns, 0, None).await.unwrap();
        let revisions = c.revisions(ns, 0, None).await.unwrap();
        serde_json::to_value((changes, revisions)).unwrap()
    };
    assert_eq!(feed(on_worker).await, feed(bob.client.clone()).await);

    // Run again: everything is already there, and the check says so.
    let (status, again) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 200, "{again}");
    let (_, check) = on_backup(&server, &name, "check").await;
    assert_eq!(check["already_there"], true, "{check}");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_streamed_restore_that_stopped_is_finished_by_running_it_again() {
    let server = OnWorker::new().await;
    let (_home, bob, export, name, _) = plant_a_stream(&server, &common::backup_key()).await;
    let path = format!(
        "/__test/{}/__restore_stopped?name={name}&pages=1",
        server.instance
    );
    let (status, stopped) = server.worker.get(&path).await;
    assert_eq!(status, 500, "{stopped}");
    assert!(
        !signed_in(&server, &bob).await,
        "no device signs in to a half-restored server"
    );

    let (status, restored) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 200, "{restored}");
    let restored: Restored = serde_json::from_value(restored).unwrap();
    assert_eq!(restored.server, stream_report(&export));
    assert!(signed_in(&server, &bob).await);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_streamed_backup_is_refused_over_other_data_with_another_key_or_altered() {
    let message = |answer: &Value| answer["message"].as_str().unwrap_or_default().to_owned();

    // Over a server that already has a user.
    let server = OnWorker::new().await;
    server.signup("dora", "pw").await;
    let (_home, _bob, _export, name, _) = plant_a_stream(&server, &common::backup_key()).await;
    let before = report(&server).await;
    let (status, refused) = on_backup(&server, &name, "restore").await;
    assert_eq!(status, 400, "{refused}");
    assert!(
        message(&refused).contains("already holds other accounts"),
        "{refused}"
    );
    assert_eq!(report(&server).await, before, "nothing changed");

    // With another key.
    let server = OnWorker::new().await;
    let (_home, _bob, _export, name, _) = plant_a_stream(&server, &BackupKey::random()).await;
    for what in ["check", "restore"] {
        let (status, refused) = on_backup(&server, &name, what).await;
        assert_eq!(status, 400, "{what}: {refused}");
        assert!(
            message(&refused).contains("cannot be read with this backup key"),
            "{what}: {refused}"
        );
    }

    // Altered: a page removed, or the end cut off.
    let server = OnWorker::new().await;
    let (_home, bob, _export, name, (header, segments)) =
        plant_a_stream(&server, &common::backup_key()).await;
    let before = report(&server).await;
    let mut removed = segments.clone();
    removed.remove(1);
    for altered in [removed, segments[..segments.len() - 1].to_vec()] {
        plant(
            &server,
            &backup_key(&server, &name),
            joined(&header, &altered),
        )
        .await;
        for what in ["check", "restore"] {
            let (status, refused) = on_backup(&server, &name, what).await;
            assert_eq!(status, 400, "{what}: {refused}");
            assert!(
                message(&refused).contains("was refused"),
                "{what}: {refused}"
            );
        }
    }
    assert_eq!(report(&server).await, before, "nothing usable restored");
    assert!(!signed_in(&server, &bob).await);
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_workers_own_backup_checks_as_already_there_just_after_it_is_taken() {
    let server = OnWorker::new().await;
    bob_with_a_file(&server).await;
    let name = hourly_check_with(&server, "?revisions=1")
        .await
        .expect("one taken")
        .0;
    let (status, check) = on_backup(&server, &name, "check").await;
    assert_eq!(status, 200, "{check}");
    let check: BackupCheck = serde_json::from_value(check).unwrap();
    assert_eq!(check.refused, None);
    assert!(check.already_there, "nothing changed since");
    assert_eq!(check.holds.users, 1);
    assert_eq!(check.holds.namespaces[0].revisions, 2);
}
