//! Backups through the `klenba-server` binary: listing them, and rebuilding a server on a
//! new machine from its bucket and backup key alone (the `server-admin` spec).

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use common::{ServerExt, TestServer};
use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, NameTag};
use klenba_protocol::{ChunkRef, Op};
use klenba_server::backup::{BackupKey, Backups};
use klenba_server::blob::S3BlobStore;
use klenba_server::testing::TestBucket;

const DAY: i64 = 24 * 60 * 60;
/// 2026-10-01 03:00:00 UTC.
const T: i64 = 1_790_823_600;

/// Runs `klenba-server` on `data_dir`, with `bucket` as its chunk store and `key`, if any,
/// as its backup key.
async fn klenba_server(
    data_dir: &Path,
    bucket: &TestBucket,
    key: Option<&BackupKey>,
    args: &[&str],
) -> Output {
    let s3 = bucket.settings();
    let mut command = Command::new(env!("CARGO_BIN_EXE_klenba-server"));
    command
        .args(args)
        .env("KLENBA_DATA_DIR", data_dir)
        .env_remove("KLENBA_CONFIG")
        .env("KLENBA_CHUNK_STORE", "s3")
        .env("KLENBA_S3_ENDPOINT", s3.endpoint.as_str())
        .env("KLENBA_S3_BUCKET", &s3.bucket)
        .env("KLENBA_S3_ACCESS_KEY_ID", &s3.access_key_id)
        .env("KLENBA_S3_SECRET_ACCESS_KEY", &s3.secret_access_key)
        .env_remove("KLENBA_BACKUP_KEY");
    if let Some(key) = key {
        command.env("KLENBA_BACKUP_KEY", key.to_hex());
    }
    // The bucket answers from this process: wait without blocking it.
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

/// Every file in `dir` with its bytes.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(e.path()).unwrap())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listing_the_backups() {
    let bucket = TestBucket::start().await;
    let mut server = TestServer::start_on(&bucket).await;
    let backups = Backups::new(
        server.state.store.clone(),
        server.dir.path().to_owned(),
        server.state.secret.clone(),
        S3BlobStore::new(&bucket.settings()).unwrap(),
        BackupKey::random(),
    );
    for day in [1, 0, 2] {
        backups.take(T + day * DAY).await.unwrap();
    }
    server.stop().await;
    let before = snapshot(server.dir.path());

    // Listing needs only the bucket.
    let listed = stdout(
        &klenba_server(
            server.dir.path(),
            &bucket,
            None,
            &["admin", "restore-backup"],
        )
        .await,
    );
    let names: Vec<&str> = listed
        .lines()
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        names,
        ["20261003T030000Z", "20261002T030000Z", "20261001T030000Z"],
        "newest first: {listed}"
    );
    assert!(listed.contains("taken 2026-10-03 03:00 UTC"), "{listed}");
    assert!(listed.contains("KiB"), "with sizes: {listed}");
    assert_eq!(snapshot(server.dir.path()), before, "nothing changed");
}

fn file_op(entry: EntryId, name: u8, chunks: &[(ChunkId, Vec<u8>)]) -> Op {
    Op::Create {
        entry_id: entry,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([name; 32]),
        encrypted_metadata: vec![name],
        chunks: chunks
            .iter()
            .map(|(id, e)| ChunkRef {
                id: *id,
                len: e.len() as u32,
            })
            .collect(),
    }
}

/// Bytes that do not repeat, so they cut into several chunks.
fn noise(len: usize, mut state: u64) -> Vec<u8> {
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_rebuilt_from_its_bucket() {
    let bucket = TestBucket::start().await;
    let mut server = TestServer::start_on(&bucket).await;
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    let mut files = Vec::new();
    for n in 0..3u8 {
        // Over the largest chunk, so every file has several, whatever the chunking key.
        let size = klenba_core::chunking::MAX_CHUNK + 1 + usize::from(n) * 1000;
        let data = noise(size, u64::from(n));
        let chunks = bob.encrypt_file(&data);
        for (id, envelope) in &chunks {
            bob.client
                .upload_chunk(ns, *id, envelope.clone())
                .await
                .unwrap();
        }
        bob.client
            .commit(ns, vec![file_op(EntryId::random(), n, &chunks)])
            .await
            .unwrap();
        files.push((data, chunks));
    }
    assert!(files[0].1.len() > 1, "several chunks to a file");

    let key = BackupKey::random();
    let taken =
        stdout(&klenba_server(server.dir.path(), &bucket, Some(&key), &["admin", "backup"]).await);
    let name = taken.trim().to_owned();
    // The old machine is gone.
    server.stop().await;

    // A new one, with the same settings and the key.
    let machine = tempfile::tempdir().unwrap();
    let report = stdout(
        &klenba_server(
            machine.path(),
            &bucket,
            Some(&key),
            &["admin", "restore-backup", &name],
        )
        .await,
    );
    assert!(
        report.contains(&format!("Restored the backup {name}")),
        "{report}"
    );
    assert!(report.contains("must sign out and in again"), "{report}");

    let rebuilt = TestServer::start_in(machine, &bucket).await;
    // Bob's device was in the backup, so it is still signed in.
    let client = rebuilt.client().with_token(&bob.session.device_token);
    assert_eq!(client.changes(ns, 0, None).await.unwrap().entries.len(), 3);
    let keys = bob.namespace_keys();
    for (data, chunks) in &files {
        let mut back = Vec::new();
        for (id, envelope) in chunks {
            let downloaded = client.download_chunk(ns, *id).await.unwrap();
            assert_eq!(&downloaded, envelope, "byte for byte");
            back.extend(klenba_core::chunking::decrypt_chunk(&keys, *id, &downloaded).unwrap());
        }
        assert_eq!(&back, data);
    }
}
