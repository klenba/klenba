//! The Worker's backups (the `server-admin` spec, "Backups on Cloudflare" and "Restoring
//! on Cloudflare") under Miniflare. Each test instance backs up its own Accounts object,
//! and the namespaces it names, under `backups/<instance>/` in the shared bucket.

mod common;

use common::OnWorker;
use klenba_api_conformance::{Account, Backend};
use klenba_client::api::Client;
use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag};
use klenba_protocol::export::{AccountsImport, NamespaceExport, NamespaceReport};
use klenba_protocol::{ChunkRef, Op, OpResult};

/// Bob, with a file committed and then changed: one chunk, one entry, two revisions.
async fn bob_with_a_file(server: &OnWorker) -> Account {
    let bob = server.signup("bob", "pw").await;
    let (id, envelope) = bob.encrypt_file(b"a file worth backing up").remove(0);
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
    bob
}

/// The instance's admin, as `klenba admin` signs in.
fn admin(server: &OnWorker) -> Client {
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

    let report = admin(&server).import_report().await.unwrap();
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
