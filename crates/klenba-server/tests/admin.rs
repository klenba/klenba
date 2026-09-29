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
