//! Runs that stop part way, as a crash or a pulled plug would, and the run after them.

mod common;

use common::Computer;
use klenba_client::ErrorKind;
use klenba_client::sync::run::Options;
use klenba_server::testing::TestServer;

/// Two synced computers; the laptop has pushed changes, and the desktop has its own, some
/// in conflict with the laptop's. Every kind of step is in the desktop's next sync.
async fn scenario() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    a.write("docs/a.txt", "a");
    a.write("docs/b.txt", "b");
    a.write("c.txt", "c");
    a.write("old/x.txt", "x");
    a.write("old/y.txt", "y");
    a.write("keep/z.txt", "z");
    a.synced().await;
    b.synced().await;

    a.write("docs/a.txt", "a, laptop");
    a.rename("c.txt", "docs/c2.txt");
    a.remove("old");
    a.write("new/n.txt", "n");
    a.synced().await;

    b.write("docs/a.txt", "a, desktop");
    b.write("keep/z.txt", "z, desktop");
    b.rename("docs/b.txt", "b.txt");
    b.write("b-new.txt", "fresh");
    (server, a, b)
}

#[tokio::test]
async fn a_run_stopped_after_any_action_is_finished_by_the_next() {
    let (_server, a, b) = scenario().await;
    b.synced().await;
    a.synced().await;
    let want = b.tree();
    assert_eq!(a.tree(), want);
    assert_eq!(
        want.keys()
            .filter(|p| p.contains("conflicted copy"))
            .count(),
        1,
        "{want:?}"
    );

    for n in 1.. {
        assert!(n < 500, "a sync that never ends");
        let (_server, a, b) = scenario().await;
        let stop = Options {
            stop_after: Some(n),
            ..Default::default()
        };
        match b.sync_with(&stop).await {
            Ok(_) => break,
            Err(e) => assert_eq!(e.kind, ErrorKind::Aborted, "stopped after {n}: {e}"),
        }
        b.synced().await;
        assert_eq!(b.tree(), want, "the desktop, stopped after {n} actions");
        a.synced().await;
        assert_eq!(
            a.tree(),
            want,
            "the laptop, after the desktop stopped after {n} actions"
        );
    }
}

#[tokio::test]
async fn an_interrupted_download_leaves_no_partial_file() {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    let big: String = (0..3 << 20)
        .map(|i| char::from(b'a' + (i * 7 % 26) as u8))
        .collect();
    a.write("big.txt", &big);
    a.synced().await;

    // The server loses its chunks for a moment: the download fails part way.
    let chunks = server.dir.path().join("chunks");
    let away = server.dir.path().join("chunks-away");
    std::fs::rename(&chunks, &away).unwrap();
    assert!(b.sync().await.is_err());
    assert!(
        !b.path("big.txt").exists(),
        "never a partial file at its real path"
    );

    // A run killed mid-download leaves its partial file in .klenba/tmp: the next run clears it.
    let tmp = b.folder.join(".klenba/tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("dl-0123456789abcdef"), "partial").unwrap();

    std::fs::rename(&away, &chunks).unwrap();
    b.synced().await;
    assert_eq!(b.read("big.txt"), big);
    let left: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
