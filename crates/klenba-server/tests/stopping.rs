//! Stopping the server (the `server-admin` spec, "Stopping"): `klenba-server serve` stops
//! on SIGTERM, which `docker stop` sends, answering the waits in flight at once.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use klenba_client::api::Client;
use klenba_core::keys::{Argon2Params, create_account};
use klenba_protocol::SignupRequest;

fn klenba_server(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_klenba-server"));
    command
        .env("KLENBA_DATA_DIR", data_dir)
        .env_remove("KLENBA_CONFIG");
    command
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test]
async fn sigterm_stops_the_server_and_answers_a_wait_at_once() {
    let dir = tempfile::tempdir().unwrap();
    stdout(klenba_server(dir.path()).arg("init").output().unwrap());
    let invited = stdout(
        klenba_server(dir.path())
            .args(["admin", "invite", "bob"])
            .output()
            .unwrap(),
    );
    let code = invited.lines().last().unwrap().trim().to_owned();

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut server = klenba_server(dir.path())
        .arg("serve")
        .env("KLENBA_LISTEN", format!("127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = Client::new(format!("http://127.0.0.1:{port}")).unwrap();
    let started = Instant::now();
    while client.health().await.is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the server did not start"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let info = client.invite(&code).await.unwrap();
    let keys =
        create_account(info.user_id, info.namespace_id, "pw", Argon2Params::MINIMUM).unwrap();
    let session = client
        .signup(&SignupRequest {
            invite_code: code,
            bundle: keys.bundle.encode(),
            password_auth_key: *keys.password_auth_key.as_bytes(),
            recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    let bob = client.with_token(session.device_token);
    let ns = info.namespace_id;
    let cursor = bob.changes(ns, 0, None).await.unwrap().cursor;
    let waiting =
        tokio::spawn(async move { bob.wait(BTreeMap::from([(ns, cursor)]), Some(60)).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waiting.is_finished(), "the wait is in flight");

    let term = Command::new("kill")
        .args(["-TERM", &server.id().to_string()])
        .status()
        .unwrap();
    assert!(term.success());
    let answered = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait answers at once, not after its 60 seconds")
        .unwrap();
    assert_eq!(answered.unwrap(), vec![], "nothing changed");

    let stopped = Instant::now();
    let status = loop {
        if let Some(status) = server.try_wait().unwrap() {
            break status;
        }
        assert!(
            stopped.elapsed() < Duration::from_secs(5),
            "the server is still running after SIGTERM"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(status.success(), "{status:?}");
}
