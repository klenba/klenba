//! Names on macOS: decomposed Unicode, a case-insensitive disk, case-only renames. These
//! run on macOS (the `test-macos` CI job) and are skipped elsewhere; set
//! `KLENBA_RUN_MACOS_TESTS=1` to run them on another system anyway.

mod common;

use common::{Computer, tree};
use klenba_server::testing::TestServer;

fn on_macos() -> bool {
    cfg!(target_os = "macos") || std::env::var_os("KLENBA_RUN_MACOS_TESTS").is_some()
}

async fn two_computers() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("mac");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    (server, a, b)
}

/// The names in the folder root, exactly as the disk spells them.
fn names(c: &Computer) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&c.folder)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".klenba")
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_decomposed_name_on_disk_is_the_same_entry() {
    if !on_macos() {
        return;
    }
    let (_server, a, b) = two_computers().await;
    a.write("caf\u{e9}.txt", "same");
    a.synced().await;

    // The Mac has the same file, its name in decomposed form.
    b.write("cafe\u{301}.txt", "same");
    let report = b.synced().await;
    assert_eq!(
        (report.uploaded, report.downloaded, report.moved),
        (0, 0, 0),
        "{:?}",
        report.lines(false)
    );
    assert_eq!(names(&b).len(), 1);
    assert_eq!(
        b.synced().await.lines(false),
        vec!["Everything is up to date."]
    );
}

#[tokio::test]
async fn a_download_colliding_by_case_becomes_a_conflicted_copy() {
    if !on_macos() {
        return;
    }
    let (_server, a, b) = two_computers().await;
    a.write("report.txt", "the laptop's");
    a.synced().await;

    b.write("Report.txt", "the mac's");
    let report = b.synced().await;
    assert_eq!(report.conflicts.len(), 1, "{:?}", report.lines(false));
    let copy = &report.conflicts[0];
    assert!(copy.starts_with("Report (conflicted copy, mac "), "{copy}");
    assert_eq!(b.read("report.txt"), "the laptop's");
    assert_eq!(b.read(copy), "the mac's");
    a.synced().await;
    assert_eq!(a.tree(), b.tree());
}

#[tokio::test]
async fn a_case_only_rename_is_applied() {
    if !on_macos() {
        return;
    }
    let (_server, a, b) = two_computers().await;
    a.write("notes.txt", "notes");
    a.synced().await;
    b.synced().await;

    a.rename("notes.txt", "Notes.txt");
    a.synced().await;
    let report = b.synced().await;
    assert_eq!(
        (report.moved, report.downloaded),
        (1, 0),
        "{:?}",
        report.lines(false)
    );
    assert_eq!(names(&b), vec!["Notes.txt"]);
    assert_eq!(b.tree(), tree(&[("Notes.txt", "notes")]));
}
