//! `klenba-server health`, as a container's health check runs it: with the server's own
//! settings, against the server running beside it.

use std::process::{Command, Output};

use klenba_server::testing::TestServer;

fn health(listen: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_klenba-server"))
        .arg("health")
        .env("KLENBA_DATA_DIR", dir.path())
        .env("KLENBA_LISTEN", listen)
        .env_remove("KLENBA_CONFIG")
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn healthy_while_the_server_runs_and_not_after() {
    let server = TestServer::start().await;
    let port = server.url.rsplit(':').next().unwrap().to_owned();
    // Listening on every interface, as in the image: asked on the loopback one.
    let listen = format!("0.0.0.0:{port}");
    let answer = tokio::task::spawn_blocking({
        let listen = listen.clone();
        move || health(&listen)
    })
    .await
    .unwrap();
    assert!(answer.status.success(), "{answer:?}");

    drop(server);
    let answer = tokio::task::spawn_blocking(move || health(&listen))
        .await
        .unwrap();
    assert_eq!(answer.status.code(), Some(1));
    let said = String::from_utf8_lossy(&answer.stderr);
    assert!(said.contains("not healthy"), "{said}");
}
