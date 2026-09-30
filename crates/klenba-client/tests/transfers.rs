//! Transfers several at a time, over a real test server: files arrive whole, an
//! interrupted run leaves nothing partial, and a bad chunk fails the run as before.

mod common;

use std::path::{Path, PathBuf};

use common::Computer;
use klenba_client::sync::run::Options;
use klenba_server::testing::TestServer;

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

async fn two_computers() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    (server, a, b)
}

/// Every file below `dir`, recursively.
fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|e| {
            if e.path().is_dir() {
                files(&e.path())
            } else {
                vec![e.path()]
            }
        })
        .collect()
}

/// Downloads in progress or left behind in the folder's work directory.
fn downloads_left(c: &Computer) -> usize {
    files(&c.folder.join(".klenba/tmp")).len()
}

fn write_small_files(c: &Computer, count: usize) {
    for n in 0..count {
        c.write(&format!("photos/p{n:03}.txt"), &format!("photo {n}"));
    }
}

/// Every photo `c` has is whole.
fn photos_are_whole(c: &Computer) -> usize {
    let mut count = 0;
    for n in 0..200 {
        let path = c.path(&format!("photos/p{n:03}.txt"));
        if path.exists() {
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("photo {n}")
            );
            count += 1;
        }
    }
    count
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_small_files() {
    let (_server, a, b) = two_computers().await;
    write_small_files(&a, 200);
    a.synced().await;
    let report = b.synced().await;
    assert_eq!(report.downloaded, 200);
    assert_eq!(photos_are_whole(&b), 200);
    assert_eq!(a.tree(), b.tree());
    assert_eq!(downloads_left(&b), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_large_file() {
    let (_server, a, b) = two_computers().await;
    let big = noise(24 << 20, 3);
    std::fs::create_dir_all(a.path("videos")).unwrap();
    std::fs::write(a.path("videos/big.bin"), &big).unwrap();
    a.synced().await;
    b.synced().await;
    assert_eq!(std::fs::read(b.path("videos/big.bin")).unwrap(), big);
    assert_eq!(downloads_left(&b), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_mid_transfer() {
    let (_server, a, b) = two_computers().await;
    write_small_files(&a, 200);
    a.synced().await;

    // Stopped after placing some files, with others being fetched ahead.
    let stopped = b
        .sync_with(&Options {
            stop_after: Some(60),
            ..Default::default()
        })
        .await;
    assert!(stopped.is_err(), "stopped part way");
    let placed = photos_are_whole(&b);
    assert!(placed > 0 && placed < 200, "{placed} placed");
    assert_eq!(downloads_left(&b), 0, "nothing half-downloaded left behind");

    b.synced().await;
    assert_eq!(photos_are_whole(&b), 200);
    assert_eq!(a.tree(), b.tree());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_fails_its_check() {
    let (server, a, b) = two_computers().await;
    write_small_files(&a, 200);
    a.synced().await;
    // Damage one stored chunk on the server.
    let chunks = server.dir.path().join("chunks");
    let stored = files(&chunks);
    let victim = stored
        .iter()
        .filter(|p| !p.strip_prefix(&chunks).unwrap().starts_with("tmp"))
        .max()
        .unwrap();
    let mut bytes = std::fs::read(victim).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(victim, bytes).unwrap();

    let err = b.sync().await.unwrap_err();
    assert!(err.to_string().contains("failed its check"), "{err}");
    let placed = photos_are_whole(&b);
    assert!(placed < 200, "the damaged one is not placed");
    assert_eq!(downloads_left(&b), 0, "nothing half-downloaded left behind");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_failing_mid_batch() {
    let (server, a, b) = two_computers().await;
    klenba_server::admin::set_quota(&server.state.store, "alice", Some(300_000))
        .await
        .unwrap();
    std::fs::create_dir_all(a.path("big")).unwrap();
    for n in 0..20u64 {
        std::fs::write(a.path(&format!("big/f{n:02}.bin")), noise(100_000, n)).unwrap();
    }
    let err = a.sync().await.unwrap_err();
    assert!(err.to_string().contains("quota"), "{err}");
    // The batch was never committed: another computer sees none of it.
    b.synced().await;
    assert!(b.tree().is_empty(), "{:?}", b.tree());
}
