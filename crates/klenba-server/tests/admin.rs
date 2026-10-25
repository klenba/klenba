//! The `klenba-server` binary: init, admin commands, admin changes applying to a
//! running server, and the export for the move to Cloudflare (the `server-admin` spec).

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{ServerExt, TestServer};

fn klenba_server(data_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_klenba-server"))
        .args(args)
        .env("KLENBA_DATA_DIR", data_dir)
        .env_remove("KLENBA_CONFIG")
        .output()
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

#[test]
fn a_new_backup_key() {
    let key = || {
        // Settings that could not load: the command must not read them.
        let output = Command::new(env!("CARGO_BIN_EXE_klenba-server"))
            .args(["admin", "backup-key"])
            .env("KLENBA_LISTEN", "not an address")
            .env_remove("KLENBA_CONFIG")
            .output()
            .unwrap();
        let printed = stdout(&output);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("password manager"),
            "the advice goes to standard error"
        );
        printed
    };
    let (first, second) = (key(), key());
    for printed in [&first, &second] {
        let line = printed.strip_suffix('\n').expect("one line");
        assert_eq!(line.len(), 64, "{printed:?}");
        assert!(line.bytes().all(|b| b.is_ascii_hexdigit()), "{printed:?}");
    }
    assert_ne!(first, second);

    let env = std::collections::HashMap::from([
        ("KLENBA_CHUNK_STORE".to_owned(), "s3".to_owned()),
        (
            "KLENBA_S3_ENDPOINT".to_owned(),
            "https://e.example".to_owned(),
        ),
        ("KLENBA_S3_BUCKET".to_owned(), "b".to_owned()),
        ("KLENBA_S3_ACCESS_KEY_ID".to_owned(), "k".to_owned()),
        ("KLENBA_S3_SECRET_ACCESS_KEY".to_owned(), "s".to_owned()),
        ("KLENBA_BACKUP_KEY".to_owned(), first.clone()),
    ]);
    let config = klenba_server::config::Config::load(None, &env).unwrap();
    assert_eq!(config.backup_key.unwrap().to_hex(), first.trim());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backup_on_demand_beside_a_running_server() {
    let bucket = klenba_server::testing::TestBucket::start().await;
    let server = TestServer::start_on(&bucket).await;
    server.signup("bob", "pw").await;
    let s3 = bucket.settings();
    let key = klenba_server::backup::BackupKey::random();
    let output = tokio::task::spawn_blocking({
        let dir = server.dir.path().to_owned();
        move || {
            Command::new(env!("CARGO_BIN_EXE_klenba-server"))
                .args(["admin", "backup"])
                .env("KLENBA_DATA_DIR", dir)
                .env_remove("KLENBA_CONFIG")
                .env("KLENBA_CHUNK_STORE", "s3")
                .env("KLENBA_S3_ENDPOINT", s3.endpoint.as_str())
                .env("KLENBA_S3_BUCKET", &s3.bucket)
                .env("KLENBA_S3_ACCESS_KEY_ID", &s3.access_key_id)
                .env("KLENBA_S3_SECRET_ACCESS_KEY", &s3.secret_access_key)
                .env("KLENBA_BACKUP_KEY", key.to_hex())
                .output()
                .unwrap()
        }
    })
    .await
    .unwrap();
    let name = stdout(&output).trim().to_owned();
    assert_eq!(name.len(), 16, "{name:?}");
    assert!(
        bucket
            .keys()
            .contains(&format!("backups/{name}.klenba-backup"))
    );
    // Still serving.
    server.signup("carol", "pw").await;
}

#[test]
fn init_admin_commands_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let err = klenba_server(&data, &["admin", "users"]);
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("run `klenba-server init` first"));

    assert!(stdout(&klenba_server(&data, &["init"])).contains("Initialized"));
    assert!(stdout(&klenba_server(&data, &["init"])).contains("already initialized"));
    assert!(stdout(&klenba_server(&data, &["admin", "users"])).contains("No users yet"));

    let invite = stdout(&klenba_server(&data, &["admin", "invite", "bob"]));
    let code = invite.lines().last().unwrap();
    assert_eq!(code.len(), 32, "{invite}");
    assert!(invite.contains("valid until"));

    let bad = klenba_server(&data, &["admin", "invite", "Bob Smith"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("lowercase letters"));
    assert!(
        !klenba_server(&data, &["admin", "disable", "nobody"])
            .status
            .success()
    );
    assert!(
        !klenba_server(&data, &["admin", "quota", "bob", "lots"])
            .status
            .success()
    );

    let invalid = Command::new(env!("CARGO_BIN_EXE_klenba-server"))
        .args(["serve"])
        .env("KLENBA_DATA_DIR", &data)
        .env("KLENBA_LISTEN", "localhost")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid setting `listen`"));
}

#[tokio::test]
async fn admin_changes_apply_to_a_running_server() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let data = server.dir.path().to_path_buf();
    let run = move |args: &'static [&'static str]| {
        let data = data.clone();
        async move {
            tokio::task::spawn_blocking(move || klenba_server(&data, args))
                .await
                .unwrap()
        }
    };

    let users = stdout(&run(&["admin", "users"]).await);
    assert!(
        users.contains("bob") && users.contains("active") && users.contains("unlimited"),
        "{users}"
    );
    assert!(users.contains("1 device"), "{users}");

    stdout(&run(&["admin", "disable", "bob"]).await);
    assert_eq!(bob.client.account().await.unwrap_err().status(), Some(403));
    stdout(&run(&["admin", "enable", "bob"]).await);
    assert!(bob.client.account().await.is_ok());

    stdout(&run(&["admin", "quota", "bob", "10GiB"]).await);
    assert_eq!(
        bob.client.account().await.unwrap().quota_bytes,
        Some(10 << 30)
    );
    assert!(stdout(&run(&["admin", "users"]).await).contains("of 10.0 GiB"));

    // A tiny quota refuses the next upload.
    stdout(&run(&["admin", "quota", "bob", "100"]).await);
    let (id, envelope) = bob.encrypt_file(&[7u8; 200]).remove(0);
    let err = bob
        .client
        .upload_chunk(bob.namespace_id, id, envelope)
        .await
        .unwrap_err();
    assert_eq!(err.status(), Some(507));
    stdout(&run(&["admin", "quota", "bob", "unlimited"]).await);
    assert_eq!(bob.client.account().await.unwrap().quota_bytes, None);
}

#[tokio::test]
async fn a_user_is_deleted_with_their_chunks_while_the_server_runs() {
    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    let (id, envelope) = bob.encrypt_file(&[7u8; 200]).remove(0);
    bob.client
        .upload_chunk(bob.namespace_id, id, envelope)
        .await
        .unwrap();
    let data = server.dir.path().to_path_buf();
    let chunk_files = |data: &Path| {
        let mut files = 0;
        let mut dirs = vec![data.join(klenba_server::datadir::CHUNKS_DIR)];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                    Ok(_) => files += 1,
                    Err(_) => {}
                }
            }
        }
        files
    };
    assert_eq!(chunk_files(&data), 1);
    let run = move |args: &'static [&'static str]| {
        let data = data.clone();
        async move {
            tokio::task::spawn_blocking(move || klenba_server(&data, args))
                .await
                .unwrap()
        }
    };

    let refused = run(&["admin", "delete", "bob"]).await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("disable"));
    assert!(bob.client.account().await.is_ok(), "still there");

    stdout(&run(&["admin", "disable", "bob"]).await);
    assert!(stdout(&run(&["admin", "delete", "bob"]).await).contains("Deleted bob"));

    assert!(!stdout(&run(&["admin", "users"]).await).contains("bob"));
    assert_eq!(
        bob.client.account().await.unwrap_err().status(),
        Some(401),
        "the device went with the user"
    );
    let data = server.dir.path().to_path_buf();
    assert_eq!(chunk_files(&data), 0, "the chunk's bytes are gone");
    assert!(
        stdout(&run(&["admin", "invite", "bob"]).await).contains("valid until"),
        "the username is free again"
    );
    assert!(!run(&["admin", "delete", "nobody"]).await.status.success());
}

// ---- The export for the move to Cloudflare ----------------------------------------------

/// The export holds every row of a server in use, its sequence value, usage and secret.
#[tokio::test]
async fn an_export_holds_everything() {
    use klenba_core::metadata::EntryKind;
    use klenba_core::{EntryId, NameTag};
    use klenba_protocol::{ChunkRef, Op, OpResult};

    let server = TestServer::start().await;
    let bob = server.signup("bob", "pw").await;
    server.login(&bob, "desktop").await;
    server.invite("carol").await;
    let (id, envelope) = bob.encrypt_file(b"a file to carry over").remove(0);
    let len = envelope.len() as u32;
    bob.client
        .upload_chunk(bob.namespace_id, id, envelope)
        .await
        .unwrap();
    let file = Op::Create {
        entry_id: EntryId::random(),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([7; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: vec![ChunkRef { id, len }],
    };
    let results = bob
        .client
        .commit(bob.namespace_id, vec![file])
        .await
        .unwrap();
    assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");

    let secret = *server.state.secret;
    let export = klenba_server::admin::export(&server.state.store, &secret, 1_800_000_000)
        .await
        .unwrap();
    assert_eq!(export.version, klenba_protocol::export::EXPORT_VERSION);
    assert_eq!(export.secret, secret);
    let accounts = &export.accounts;
    assert_eq!(accounts.users.len(), 1);
    assert_eq!(accounts.users[0].username, "bob");
    assert_eq!(accounts.users[0].bundle, bob.keys.bundle.encode());
    assert_eq!(
        accounts.devices.len(),
        2,
        "the first device and the desktop"
    );
    assert_eq!(
        accounts.invites.len(),
        2,
        "bob's, used, and carol's, pending"
    );
    assert_eq!(accounts.owners.len(), 1);
    assert_eq!(accounts.mounts.len(), 1);
    assert_eq!(accounts.mounts[0].path, "/");

    assert_eq!(export.namespaces.len(), 1);
    let ns = &export.namespaces[0];
    assert_eq!(ns.id, bob.namespace_id);
    assert_eq!((ns.seq, ns.usage_bytes), (1, u64::from(len)));
    assert_eq!(ns.entries.len(), 1);
    assert_eq!(ns.revisions.len(), 1);
    assert_eq!(ns.revisions[0].chunks, vec![ChunkRef { id, len }]);
    assert_eq!(ns.revisions[0].device_id, Some(bob.session.device_id));
    assert_eq!(ns.chunks.len(), 1);
    assert!(ns.chunks[0].referenced);
    assert!(ns.chunks[0].blob_name.is_some(), "stored under a name");
    let expected = export.expected_report();
    assert_eq!(
        (
            expected.users,
            expected.devices,
            expected.namespaces[0].revisions
        ),
        (1, 2, 1)
    );
}

/// `admin export` writes the file readable only by its owner.
#[test]
fn the_export_file_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    stdout(&klenba_server(&data, &["init"]));
    stdout(&klenba_server(&data, &["admin", "invite", "bob"]));
    let file = dir.path().join("export.json");
    std::fs::write(&file, "an older file, readable by anyone").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

    let out = stdout(&klenba_server(
        &data,
        &["admin", "export", file.to_str().unwrap()],
    ));
    assert!(
        out.contains("Exported 0 users, 0 devices and 0 namespaces"),
        "{out}"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let export: klenba_protocol::export::Export =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(export.accounts.invites.len(), 1);
    assert_eq!(export.accounts.invites[0].username, "bob");
}
