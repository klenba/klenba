//! A server keeping its chunks in a bucket (an S3-compatible one in this process): two
//! computers syncing, a large file in many chunks, and a restore, all as over disk.

mod common;

use common::Computer;
use klenba_client::history::plan::Target;
use klenba_client::history::run::restore;
use klenba_client::prompt::ScriptedPrompt;
use klenba_server::testing::{TestBucket, TestServer};

/// Bytes that do not repeat, so every chunk is different.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_computers_over_a_bucket() {
    let bucket = TestBucket::start().await;
    let server = TestServer::start_on(&bucket).await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;

    a.write("docs/plan.txt", "the plan");
    let big = noise(20 << 20, 7);
    std::fs::create_dir_all(a.path("videos")).unwrap();
    std::fs::write(a.path("videos/big.bin"), &big).unwrap();
    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("docs/plan.txt"), "the plan");
    assert_eq!(
        std::fs::read(b.path("videos/big.bin")).unwrap(),
        big,
        "byte for byte"
    );
    // Chunks are at most 8 MiB, so 20 MiB is at least 3, whatever the chunking key; with
    // the plan, at least 4 objects.
    assert!(
        bucket.keys().len() >= 4,
        "a 20 MiB file is several chunks: {:?}",
        bucket.keys().len()
    );
    let on_disk: Vec<_> = walk(&server.dir.path().join("chunks"));
    assert!(
        on_disk.is_empty(),
        "no chunk bytes in the data directory: {on_disk:?}"
    );

    // Deleted on one computer, restored there, and back on the other.
    a.remove("docs/plan.txt");
    a.synced().await;
    b.synced().await;
    assert!(!b.path("docs/plan.txt").exists());
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    let done = restore(
        &a.paths,
        a.store(),
        &["docs".into(), "plan.txt".into()],
        Target::Last,
        true,
        &mut quiet,
    )
    .await
    .unwrap();
    assert_eq!(done.done, 1);
    b.synced().await;
    assert_eq!(b.read("docs/plan.txt"), "the plan");
    assert_eq!(a.tree(), b.tree());
}

/// Every file below `dir`, skipping the temp folder.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name() != "tmp")
        .flat_map(|e| {
            if e.path().is_dir() {
                walk(&e.path())
            } else {
                vec![e.path()]
            }
        })
        .collect()
}
