//! The `klenba-server` binary: init, admin commands, and admin changes applying to a
//! running server (the `server-admin` spec).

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
