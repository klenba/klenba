//! A namespace object's calls for streamed backups (the `server-admin` spec, "Backups on
//! Cloudflare" and "Restoring on Cloudflare"; design D1, D2 and D6), under Miniflare: a
//! namespace copied as of the start of its copy, page by page, and pages written back
//! into an empty namespace.

mod common;

use std::collections::BTreeMap;

use common::{commit, create, entry, name, namespace, update, worker};
use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId};
use klenba_protocol::export::{BackupPage, ExportedChunk, NamespaceExport, NamespaceReport};
use klenba_protocol::{ChunkRef, Op};
use serde_json::{Value, json};

fn chunk(n: u8) -> ChunkRef {
    ChunkRef {
        id: ChunkId::from_bytes([n; 32]),
        len: 10 + u32::from(n),
    }
}

/// Records chunk `n`, as an upload does once its bytes are stored.
async fn record(w: &common::Worker, ns: &str, n: u8) {
    let body = json!({
        "id": chunk(n).id.to_hex(),
        "size": 10 + u64::from(n),
        "name": format!("blob{n}"),
        "now": 1000,
    });
    let (status, recorded) = w.post(&format!("/ns/{ns}/record"), body).await;
    assert_eq!((status, &recorded["outcome"]), (200, &json!("recorded")));
}

/// A namespace with files created, changed, moved and deleted, chunks shared between
/// them, and one chunk uploaded and never committed.
async fn a_namespace_with_history(w: &common::Worker) -> String {
    let ns = namespace();
    for n in 1..=4 {
        record(w, &ns, n).await;
    }
    commit(w, &ns, vec![create(1, 1), create(2, 2), create(3, 3)]).await;
    commit(
        w,
        &ns,
        vec![
            update(1, 1, vec![chunk(1)]),
            update(2, 1, vec![chunk(1), chunk(2)]),
            update(3, 1, vec![chunk(3)]),
        ],
    )
    .await;
    let moved = Op::Move {
        entry_id: entry(3),
        base_rev: 2,
        kind: EntryKind::File,
        parent_id: EntryId::ROOT,
        name_tag: name(30),
        encrypted_metadata: vec![3],
    };
    let deleted = Op::Delete {
        entry_id: entry(2),
        base_rev: 2,
    };
    // Entry 2's name, free again, taken by a new entry.
    let results = commit(w, &ns, vec![moved, deleted, create(5, 2)]).await;
    assert!(results.iter().all(|(r, _)| r == "ok"), "{results:?}");
    record(w, &ns, 9).await;
    ns
}

async fn export(w: &common::Worker, ns: &str) -> NamespaceExport {
    let (status, export) = w.get(&format!("/ns/{ns}/export")).await;
    assert_eq!(status, 200, "{export}");
    serde_json::from_value(export).unwrap()
}

async fn backup_start(w: &common::Worker, ns: &str) -> NamespaceReport {
    let (status, report) = w.get(&format!("/ns/{ns}/backup_start")).await;
    assert_eq!(status, 200, "{report}");
    serde_json::from_value(report).unwrap()
}

async fn report(w: &common::Worker, ns: &str) -> NamespaceReport {
    let (status, report) = w.get(&format!("/ns/{ns}/report")).await;
    assert_eq!(status, 200, "{report}");
    serde_json::from_value(report).unwrap()
}

/// The page after `after` up to `upto`, with limits as given, and where it ends.
async fn page(
    w: &common::Worker,
    ns: &str,
    after: u64,
    upto: u64,
    limits: &str,
) -> (BackupPage, u64) {
    let url = format!(
        "{}/ns/{ns}/backup_page?after={after}&upto={upto}{limits}",
        w.url
    );
    let response = common::client().get(url).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let end = response.headers()["X-Klenba-Page-End"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    (response.json().await.unwrap(), end)
}

/// Every page up to `upto`, with limits as given.
async fn pages(w: &common::Worker, ns: &str, upto: u64, limits: &str) -> Vec<BackupPage> {
    let mut pages = Vec::new();
    let mut after = 0;
    while after < upto {
        let (page, end) = page(w, ns, after, upto, limits).await;
        assert!(end > after, "a page moves on: {after} to {end}");
        assert!(!page.revisions.is_empty(), "no page is empty");
        assert_eq!(page.revisions.last().unwrap().seq, end);
        assert!(page.revisions.iter().all(|r| r.seq > after && r.seq <= end));
        after = end;
        pages.push(page);
    }
    pages
}

/// The pages' chunk records, each once, by ID.
fn chunks_of(pages: &[BackupPage]) -> BTreeMap<ChunkId, ExportedChunk> {
    pages
        .iter()
        .flat_map(|p| p.chunks.iter().cloned())
        .map(|c| (c.id, c))
        .collect()
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_pages_hold_the_namespace_as_it_was_when_its_copy_began() {
    let w = worker().await;
    let ns = a_namespace_with_history(w).await;
    let before = export(w, &ns).await;
    let start = backup_start(w, &ns).await;

    let committed: Vec<&ExportedChunk> = before.chunks.iter().filter(|c| c.referenced).collect();
    assert_eq!(
        (start.seq, start.entries, start.revisions, start.chunks),
        (
            before.seq,
            before.entries.len() as u64,
            before.revisions.len() as u64,
            committed.len() as u64
        )
    );
    assert_eq!(
        start.usage_bytes,
        committed.iter().map(|c| c.size).sum::<u64>(),
        "the usage of the committed chunks only"
    );

    // A commit after the copy began is not in it.
    commit(w, &ns, vec![create(6, 6)]).await;
    let pages = pages(w, &ns, start.seq, "&revisions=2").await;
    assert!(pages.len() >= 4, "{} pages", pages.len());
    assert!(pages.iter().all(|p| p.revisions.len() <= 2));
    let revisions: Vec<_> = pages.iter().flat_map(|p| p.revisions.clone()).collect();
    assert_eq!(revisions, before.revisions, "every revision once, in order");

    let chunks = chunks_of(&pages);
    assert_eq!(
        chunks.values().collect::<Vec<_>>(),
        committed,
        "the chunks committed revisions use"
    );
    assert!(
        !chunks.contains_key(&chunk(9).id),
        "never the upload that was never committed"
    );
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn pages_end_at_the_chunk_reference_limit_but_are_never_empty() {
    let w = worker().await;
    let ns = namespace();
    for n in 1..=6 {
        record(w, &ns, n).await;
    }
    let with_two = |n: u32, a: u8| Op::Create {
        entry_id: entry(n),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: name(n),
        encrypted_metadata: vec![1],
        chunks: vec![chunk(a), chunk(a + 1)],
    };
    commit(w, &ns, vec![with_two(1, 1), with_two(2, 3), with_two(3, 5)]).await;

    let sizes = |pages: Vec<BackupPage>| -> Vec<usize> {
        pages.iter().map(|p| p.revisions.len()).collect()
    };
    assert_eq!(sizes(pages(w, &ns, 3, "").await), [3], "all in one");
    assert_eq!(sizes(pages(w, &ns, 3, "&refs=4").await), [2, 1]);
    assert_eq!(sizes(pages(w, &ns, 3, "&refs=3").await), [1, 1, 1]);
    assert_eq!(
        sizes(pages(w, &ns, 3, "&refs=1").await),
        [1, 1, 1],
        "one revision over the limit still makes a page"
    );
    let (page, end) = page(w, &ns, 3, 3, "").await;
    assert_eq!((page.revisions.len(), end), (0, 3), "nothing left");
}

/// Writes `page` into the namespace `ns`.
async fn restore_page(w: &common::Worker, ns: &str, page: &BackupPage) -> (u16, Value) {
    let body = serde_json::to_value(page).unwrap();
    w.post(&format!("/ns/{ns}/restore_page"), body).await
}

/// `report`, as a report on the namespace `ns`.
fn for_namespace(report: &NamespaceReport, ns: &str) -> Value {
    let mut report = serde_json::to_value(report).unwrap();
    report["id"] = json!(ns);
    report
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn pages_written_into_an_empty_namespace_give_it_back_as_it_was() {
    let w = worker().await;
    let source = a_namespace_with_history(w).await;
    let start = backup_start(w, &source).await;
    let pages = pages(w, &source, start.seq, "&revisions=2").await;

    let target = namespace();
    // An upload of one of the backup's chunks, never committed, is already there.
    record(w, &target, 1).await;
    let backup = for_namespace(&start, &target);
    let ask = |ns: String, backup: Value| async move {
        w.post(&format!("/ns/{ns}/restore_status"), backup).await
    };
    assert_eq!(
        ask(target.clone(), backup.clone()).await,
        (200, json!("imported")),
        "empty: to restore"
    );
    // Every page twice, as when a restore that stopped is run again.
    for _ in 0..2 {
        for page in &pages {
            let (status, answer) = restore_page(w, &target, page).await;
            assert_eq!(status, 200, "{answer}");
        }
    }
    let (status, answer) = w
        .post(&format!("/ns/{target}/restore_finish"), backup.clone())
        .await;
    assert_eq!(status, 200, "{answer}");

    let restored = report(w, &target).await;
    assert_eq!(
        serde_json::to_value(&restored).unwrap(),
        backup,
        "the backup's sequence value, usage and counts"
    );
    for feed in ["changes", "revisions"] {
        let path = |ns: &str| format!("/ns/{ns}/{feed}?since=0");
        assert_eq!(
            w.get(&path(&target)).await,
            w.get(&path(&source)).await,
            "the same {feed} feed"
        );
    }

    assert_eq!(
        ask(target.clone(), backup.clone()).await,
        (200, json!("already_there"))
    );
    let (status_code, refused) = restore_page(w, &target, &pages[0]).await;
    assert_eq!(status_code, 400, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("already holds other data"),
        "{refused}"
    );
    let mut later = backup.clone();
    later["seq"] = json!(start.seq + 1);
    let (status_code, refused) = ask(target.clone(), later).await;
    assert_eq!(status_code, 400, "other data: {refused}");
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn a_restore_missing_a_page_is_not_finished() {
    let w = worker().await;
    let source = a_namespace_with_history(w).await;
    let start = backup_start(w, &source).await;
    let pages = pages(w, &source, start.seq, "&revisions=2").await;

    let target = namespace();
    let backup = for_namespace(&start, &target);
    for page in pages.iter().skip(1) {
        let (status, answer) = restore_page(w, &target, page).await;
        assert_eq!(status, 200, "{answer}");
    }
    let (status, refused) = w
        .post(&format!("/ns/{target}/restore_finish"), backup.clone())
        .await;
    assert_eq!(status, 400, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("does not hold what the backup does"),
        "{refused}"
    );
    assert_eq!(report(w, &target).await.seq, 0, "not finished");

    // The missing page arrives, as when the restore is run again: now it finishes.
    restore_page(w, &target, &pages[0]).await;
    let (status, answer) = w
        .post(&format!("/ns/{target}/restore_finish"), backup.clone())
        .await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(report(w, &target).await.seq, start.seq);
}

/// The move's import into `ns` of `export`, or with `dry_run` what it would do.
async fn import(
    w: &common::Worker,
    ns: &str,
    export: &NamespaceExport,
    dry_run: bool,
) -> (u16, Value) {
    let mut body = serde_json::to_value(export).unwrap();
    body["id"] = json!(ns);
    let call = if dry_run { "import_dry_run" } else { "import" };
    w.post(&format!("/ns/{ns}/{call}"), body).await
}

#[tokio::test]
#[ignore = "needs Node.js and worker-build: run with --ignored"]
async fn the_moves_import_decides_by_counts_before_rows() {
    let w = worker().await;
    let source = a_namespace_with_history(w).await;
    let file = export(w, &source).await;

    let target = namespace();
    assert_eq!(
        import(w, &target, &file, true).await,
        (200, json!("imported"))
    );
    assert_eq!(
        import(w, &target, &file, false).await,
        (200, json!("imported"))
    );
    assert_eq!(
        import(w, &target, &file, true).await,
        (200, json!("already_there")),
        "the same counts, and then the same rows"
    );

    // Other data: one commit, so the counts already differ from the file's.
    let other = namespace();
    commit(w, &other, vec![create(1, 1)]).await;
    let (status, refused) = import(w, &other, &file, true).await;
    assert_eq!(status, 400, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("already holds other data"),
        "{refused}"
    );
}
