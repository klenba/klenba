//! `klenba sync` end to end: two computers on one account, a real server, real folders.

mod common;

use common::{Computer, tree};
use klenba_client::ErrorKind;
use klenba_client::prompt::ScriptedPrompt;
use klenba_client::sync::run::{self, Options};
use klenba_server::testing::TestServer;

/// Two computers signed in to the same account, each with its own folder.
async fn two_computers() -> (TestServer, Computer, Computer) {
    let server = TestServer::start().await;
    let a = Computer::new("laptop");
    let b = Computer::new("desktop");
    a.sign_up(&server, "alice").await;
    b.log_in(&server, "alice").await;
    (server, a, b)
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[tokio::test]
async fn two_computers_converge() {
    let (_server, a, b) = two_computers().await;
    a.write("docs/a.txt", "alpha");
    a.write("b.txt", "bravo");
    a.mkdir("empty");
    let report = a.synced().await;
    assert_eq!(report.uploaded, 2);

    let report = b.synced().await;
    assert_eq!(report.downloaded, 2);
    assert_eq!(b.tree(), a.tree());
    assert_eq!(
        b.tree(),
        tree(&[
            ("b.txt", "bravo"),
            ("docs/", ""),
            ("docs/a.txt", "alpha"),
            ("empty/", "")
        ])
    );

    b.write("docs/a.txt", "alpha 2");
    b.write("c.txt", "charlie");
    b.synced().await;
    a.synced().await;
    assert_eq!(a.tree(), b.tree());
    assert_eq!(a.read("docs/a.txt"), "alpha 2");

    let again = a.synced().await;
    assert_eq!(again.lines(false), vec!["Everything is up to date."]);
}

#[tokio::test]
async fn a_rename_is_recorded_as_a_move() {
    let (_server, a, b) = two_computers().await;
    a.write("report.txt", "the report");
    a.synced().await;
    b.synced().await;

    a.mkdir("docs");
    a.rename("report.txt", "docs/final.txt");
    let report = a.synced().await;
    assert_eq!(
        report.uploaded,
        0,
        "nothing new to upload: {:?}",
        report.lines(false)
    );

    let report = b.synced().await;
    assert_eq!(
        (report.downloaded, report.moved),
        (0, 1),
        "{:?}",
        report.lines(false)
    );
    assert_eq!(
        b.tree(),
        tree(&[("docs/", ""), ("docs/final.txt", "the report")])
    );
}

#[tokio::test]
async fn both_edited_keeps_both_versions() {
    let (_server, a, b) = two_computers().await;
    a.write("a.txt", "original");
    a.synced().await;
    b.synced().await;

    a.write("a.txt", "laptop's edit");
    a.synced().await;
    b.write("a.txt", "desktop's edit, longer");
    let report = b.synced().await;
    let copy = format!("a (conflicted copy, desktop {}).txt", today());
    assert_eq!(report.conflicts, vec![copy.clone()]);
    assert_eq!(b.read("a.txt"), "laptop's edit");
    assert_eq!(b.read(&copy), "desktop's edit, longer");

    a.synced().await;
    assert_eq!(a.tree(), b.tree());
}

#[tokio::test]
async fn an_edit_wins_over_a_deletion_either_way() {
    let (_server, a, b) = two_computers().await;
    a.write("x.txt", "x");
    a.write("y.txt", "y");
    a.synced().await;
    b.synced().await;

    // Deleted there, edited here: comes back.
    a.remove("x.txt");
    a.synced().await;
    b.write("x.txt", "x, edited");
    b.synced().await;
    assert_eq!(b.read("x.txt"), "x, edited");

    // Edited there, deleted here: downloaded again.
    a.write("y.txt", "y, edited");
    a.synced().await;
    b.remove("y.txt");
    b.synced().await;
    assert_eq!(b.read("y.txt"), "y, edited");

    a.synced().await;
    assert_eq!(
        a.tree(),
        tree(&[("x.txt", "x, edited"), ("y.txt", "y, edited")])
    );
}

#[tokio::test]
async fn a_first_sync_adopts_identical_files() {
    let (_server, a, b) = two_computers().await;
    a.write("docs/same.txt", "same on both");
    a.write("differs.txt", "the laptop's");
    a.synced().await;

    b.write("docs/same.txt", "same on both");
    b.write("differs.txt", "the desktop's");
    let report = b.synced().await;
    assert_eq!(
        report.downloaded, 1,
        "only the server's version of the one that differs"
    );
    assert_eq!(
        report.uploaded, 1,
        "only the desktop's version of the one that differs"
    );
    let copy = format!("differs (conflicted copy, desktop {}).txt", today());
    assert_eq!(
        b.tree(),
        tree(&[
            ("differs.txt", "the laptop's"),
            (&copy, "the desktop's"),
            ("docs/", ""),
            ("docs/same.txt", "same on both"),
        ])
    );
}

#[tokio::test]
async fn many_deletions_need_confirmation() {
    let (_server, a, b) = two_computers().await;
    for i in 0..30 {
        a.write(&format!("f{i:02}.txt"), "content");
    }
    a.synced().await;
    b.synced().await;

    for i in 0..30 {
        a.remove(&format!("f{i:02}.txt"));
    }
    let refused = a.sync().await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::NeedsConfirmation);
    assert!(refused.to_string().contains("--allow-deletes"), "{refused}");
    let allow = Options {
        allow_deletes: true,
        ..Default::default()
    };
    a.sync_with(&allow).await.unwrap();

    // Deleted by another device: stopped in a script, files untouched.
    let refused = b.sync().await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("would delete 30 files and folders"),
        "{refused}"
    );
    assert_eq!(b.tree().len(), 30);

    // At a terminal, the person is asked; "n" keeps everything.
    let mut no = ScriptedPrompt::new(|_: &str, _: &[String]| Some("n".to_owned())).at_terminal();
    let refused = run::sync(&b.paths, b.store(), &Options::default(), &mut no)
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Aborted);
    assert!(no.transcript().contains("f00.txt"), "{}", no.transcript());
    assert_eq!(b.tree().len(), 30);

    let mut yes = ScriptedPrompt::new(|_: &str, _: &[String]| Some("y".to_owned())).at_terminal();
    run::sync(&b.paths, b.store(), &Options::default(), &mut yes)
        .await
        .unwrap();
    assert!(b.tree().is_empty());
}

/// Many items left out for one reason make one line of the report, with how many and an
/// example; `--skipped` lists each of them.
#[tokio::test]
async fn skipped_items_are_one_line_per_reason() {
    let (_server, a, _b) = two_computers().await;
    a.write("notes.txt", "notes");
    for name in ["one", "two", "three"] {
        std::os::unix::fs::symlink("notes.txt", a.path(name)).unwrap();
    }
    let report = a.sync().await.unwrap();
    assert_eq!(report.skipped.len(), 3);
    let link = "not synced, symbolic links are not synced";
    let grouped: Vec<String> = report
        .lines(false)
        .into_iter()
        .filter(|l| l.contains(link))
        .collect();
    assert_eq!(grouped.len(), 1, "{grouped:?}");
    assert!(grouped[0].starts_with(&format!("{link}: 3 items, such as ")));
    let every: Vec<String> = report
        .lines(true)
        .into_iter()
        .filter(|l| l.ends_with(link))
        .collect();
    assert_eq!(every.len(), 3, "{every:?}");
}

#[tokio::test]
async fn junk_is_ignored_and_invalid_names_are_reported() {
    let (_server, a, b) = two_computers().await;
    a.write(".DS_Store", "junk");
    a.write("docs/._notes.txt", "junk");
    a.write("docs/notes.txt", "notes");
    a.write("what?.txt", "invalid on Windows");
    let report = a.sync().await.unwrap();
    assert!(report.failed());
    assert!(
        report.skipped.iter().any(|s| s.path == "what?.txt"),
        "{:?}",
        report.skipped
    );

    b.synced().await;
    assert_eq!(
        b.tree(),
        tree(&[("docs/", ""), ("docs/notes.txt", "notes")])
    );
}

/// Whether the run reported `path` as skipped.
fn skipped(report: &run::Report, path: &str) -> bool {
    report.skipped.iter().any(|s| s.path == path)
}

/// A synced file replaced by a symbolic link is skipped, not deleted: the server and the
/// other computer keep it as last synced.
#[tokio::test]
async fn a_synced_file_replaced_by_a_link_is_kept() {
    let (_server, a, b) = two_computers().await;
    a.write("notes.txt", "notes");
    a.write("other.txt", "other");
    a.synced().await;
    b.synced().await;

    a.remove("notes.txt");
    std::os::unix::fs::symlink("other.txt", a.path("notes.txt")).unwrap();
    let report = a.sync().await.unwrap();
    assert!(skipped(&report, "notes.txt"), "{:?}", report.skipped);
    assert_eq!(report.deleted_there, 0);

    b.synced().await;
    assert_eq!(
        b.tree(),
        tree(&[("notes.txt", "notes"), ("other.txt", "other")])
    );
}

/// A synced folder moved out of the sync folder and replaced by a link to its new place
/// deletes nothing, and asks nothing.
#[tokio::test]
async fn a_synced_folder_replaced_by_a_link_is_kept() {
    let (_server, a, b) = two_computers().await;
    for name in ["one", "two", "three"] {
        a.write(&format!("Projects/{name}.txt"), name);
    }
    a.synced().await;
    b.synced().await;

    let outside = tempfile::tempdir().unwrap();
    let moved = outside.path().join("Projects");
    std::fs::create_dir(&moved).unwrap();
    for name in ["one", "two", "three"] {
        std::fs::rename(
            a.path(&format!("Projects/{name}.txt")),
            moved.join(format!("{name}.txt")),
        )
        .unwrap();
    }
    a.remove("Projects");
    std::os::unix::fs::symlink(&moved, a.path("Projects")).unwrap();
    let report = a.sync().await.unwrap();
    assert!(skipped(&report, "Projects"), "{:?}", report.skipped);
    assert_eq!(report.deleted_there, 0);

    b.synced().await;
    assert_eq!(
        b.tree(),
        tree(&[
            ("Projects/", ""),
            ("Projects/one.txt", "one"),
            ("Projects/three.txt", "three"),
            ("Projects/two.txt", "two"),
        ])
    );
}

/// A file another computer creates below a path that is a link here is not written through
/// the link, and so is not later read as deleted here (issue #7).
#[tokio::test]
async fn nothing_is_downloaded_below_a_link() {
    let (_server, a, b) = two_computers().await;
    let outside = tempfile::tempdir().unwrap();
    b.mkdir("");
    std::os::unix::fs::symlink(outside.path(), b.path("Projects")).unwrap();

    a.write("Projects/a.txt", "a");
    a.write("Projects/deep/b.txt", "b");
    a.synced().await;
    let theirs = a.tree();

    for _ in 0..2 {
        let report = b.sync().await.unwrap();
        assert!(skipped(&report, "Projects/a.txt"), "{:?}", report.skipped);
        assert!(skipped(&report, "Projects/deep"), "{:?}", report.skipped);
        assert_eq!(report.deleted_there, 0);
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
    a.synced().await;
    assert_eq!(a.tree(), theirs);

    std::fs::remove_file(b.path("Projects")).unwrap();
    b.synced().await;
    assert_eq!(b.tree(), theirs);
}

/// A synced file renamed to a name another platform forbids is skipped under its new
/// name, and kept under its old one on the server.
#[tokio::test]
async fn a_synced_file_renamed_to_a_forbidden_name_is_kept() {
    let (_server, a, b) = two_computers().await;
    a.write("notes.txt", "notes");
    a.synced().await;
    b.synced().await;

    a.rename("notes.txt", "notes:v2.txt");
    let report = a.sync().await.unwrap();
    assert!(skipped(&report, "notes:v2.txt"), "{:?}", report.skipped);
    assert_eq!(report.deleted_there, 0);

    b.synced().await;
    assert_eq!(b.tree(), tree(&[("notes.txt", "notes")]));
}

/// A skipped item that holds a synced entry says the server keeps it, in a line of its own
/// apart from items of the same kind that were never synced.
#[tokio::test]
async fn a_held_item_says_the_server_keeps_it() {
    let (_server, a, _b) = two_computers().await;
    a.write("notes.txt", "notes");
    a.write("other.txt", "other");
    a.synced().await;
    a.remove("notes.txt");
    std::os::unix::fs::symlink("other.txt", a.path("notes.txt")).unwrap();
    std::os::unix::fs::symlink("other.txt", a.path("new-link")).unwrap();

    let report = a.sync().await.unwrap();
    let link = "not synced, symbolic links are not synced";
    let kept = format!("{link}; the server keeps its last synced version");
    let lines: Vec<String> = report
        .lines(false)
        .into_iter()
        .filter(|l| l.contains(link))
        .collect();
    assert_eq!(
        lines,
        [format!("new-link: {link}"), format!("notes.txt: {kept}")],
        "{lines:?}"
    );
    let every: Vec<String> = report
        .lines(true)
        .into_iter()
        .filter(|l| l.contains(link))
        .collect();
    assert_eq!(every.len(), 2, "{every:?}");
}

/// Sets `path`'s mode, as `chmod` does.
fn chmod(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Makes `path` unreadable to this process, or says the test cannot run: root reads and
/// lists anything whatever its mode.
fn make_unreadable(path: &std::path::Path) -> bool {
    chmod(path, 0o000);
    let readable = if path.is_dir() {
        std::fs::read_dir(path).is_ok()
    } else {
        std::fs::File::open(path).is_ok()
    };
    if readable {
        chmod(path, 0o755);
        eprintln!("skipped: running as root, which reads {}", path.display());
    }
    !readable
}

/// A synced file this computer cannot read is not overwritten by another computer's edit,
/// and takes that edit, with no conflicted copy, once it can be read again.
#[tokio::test]
async fn a_held_file_waits_for_another_computers_edit() {
    let (_server, a, b) = two_computers().await;
    a.write("secret.txt", "secret");
    a.synced().await;
    b.synced().await;
    if !make_unreadable(&a.path("secret.txt")) {
        return;
    }

    b.write("secret.txt", "secret, edited there");
    b.synced().await;
    let report = a.sync().await.unwrap();
    assert!(skipped(&report, "secret.txt"), "{:?}", report.skipped);
    assert_eq!(report.downloaded, 0);
    chmod(&a.path("secret.txt"), 0o644);
    assert_eq!(a.read("secret.txt"), "secret");

    let report = a.synced().await;
    assert_eq!(report.downloaded, 1);
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(a.read("secret.txt"), "secret, edited there");
}

/// A held file edited here too is merged as any file edited on both computers: both
/// versions are kept.
#[tokio::test]
async fn a_held_file_edited_on_both_computers_keeps_both() {
    let (_server, a, b) = two_computers().await;
    a.write("secret.txt", "secret");
    a.synced().await;
    b.synced().await;
    a.write("secret.txt", "secret, edited here while held");
    if !make_unreadable(&a.path("secret.txt")) {
        return;
    }

    b.write("secret.txt", "secret, edited there");
    b.synced().await;
    a.sync().await.unwrap();
    chmod(&a.path("secret.txt"), 0o644);
    let report = a.synced().await;
    assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
    let copy = &report.conflicts[0];
    let mut versions = vec![a.read("secret.txt"), a.read(copy)];
    versions.sort();
    assert_eq!(
        versions,
        ["secret, edited here while held", "secret, edited there"]
    );
}

/// A folder deleted on another computer stays here while it holds a file this computer
/// cannot read, and goes once the file can be read again, unchanged.
#[tokio::test]
async fn a_folder_deleted_elsewhere_stays_around_a_held_file() {
    let (_server, a, b) = two_computers().await;
    a.write("docs/secret.txt", "secret");
    a.write("other.txt", "other");
    a.synced().await;
    b.synced().await;
    if !make_unreadable(&a.path("docs/secret.txt")) {
        return;
    }

    b.remove("docs");
    b.synced().await;
    let report = a.sync().await.unwrap();
    assert_eq!(report.deleted_here, 0);
    chmod(&a.path("docs/secret.txt"), 0o644);
    assert_eq!(a.read("docs/secret.txt"), "secret");

    a.synced().await;
    assert_eq!(a.tree(), tree(&[("other.txt", "other")]));
}

/// A folder that cannot be listed holds what was synced in it, and the rest of the folder
/// syncs.
#[tokio::test]
async fn a_folder_that_cannot_be_listed_holds_its_files() {
    let (_server, a, b) = two_computers().await;
    a.write("private/one.txt", "one");
    a.write("private/two.txt", "two");
    a.synced().await;
    b.synced().await;
    if !make_unreadable(&a.path("private")) {
        return;
    }

    a.write("notes.txt", "notes");
    let report = a.sync().await.unwrap();
    chmod(&a.path("private"), 0o755);
    assert!(skipped(&report, "private"), "{:?}", report.skipped);
    assert_eq!((report.uploaded, report.deleted_there), (1, 0));

    b.synced().await;
    assert_eq!(
        b.tree(),
        tree(&[
            ("notes.txt", "notes"),
            ("private/", ""),
            ("private/one.txt", "one"),
            ("private/two.txt", "two"),
        ])
    );
}

#[tokio::test]
async fn unchanged_files_are_not_read() {
    let (_server, a, _b) = two_computers().await;
    for i in 0..5 {
        a.write(&format!("f{i}.txt"), &format!("file {i}"));
    }
    assert_eq!(a.synced().await.files_read, 5);
    assert_eq!(a.synced().await.files_read, 0);
    a.write("f3.txt", "file 3, edited");
    assert_eq!(a.synced().await.files_read, 1);
}

#[tokio::test]
async fn a_missing_folder_is_refused() {
    let (_server, a, b) = two_computers().await;
    a.write("keep.txt", "keep me");
    a.synced().await;
    b.synced().await;

    std::fs::rename(&a.folder, a.folder.with_file_name("Klenba-moved")).unwrap();
    let refused = a.sync().await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Folder);
    assert!(refused.to_string().contains("missing"), "{refused}");
    b.synced().await;
    assert_eq!(b.tree(), tree(&[("keep.txt", "keep me")]));
}

#[tokio::test]
async fn logging_out_keeps_the_files_and_forgets_the_sync_state() {
    let (server, a, _b) = two_computers().await;
    a.write("docs/a.txt", "alpha");
    a.synced().await;
    let state = klenba_client::sync::state::state_path(&a.paths);
    assert!(state.exists() && a.folder.join(".klenba").exists());

    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    klenba_client::account::logout(&a.paths, &mut quiet, a.store(), false)
        .await
        .unwrap();
    assert!(!state.exists(), "the sync state is removed");
    assert!(
        !a.folder.join(".klenba").exists(),
        "the folder's .klenba is removed"
    );
    assert_eq!(
        a.tree(),
        tree(&[("docs/", ""), ("docs/a.txt", "alpha")]),
        "the files stay"
    );

    // Signed in again, the next sync is a first sync that adopts what is there.
    a.log_in(&server, "alice").await;
    let report = a.synced().await;
    assert_eq!(
        (report.uploaded, report.downloaded),
        (0, 0),
        "{:?}",
        report.lines(false)
    );
    assert!(report.conflicts.is_empty());
}

#[tokio::test]
async fn a_change_racing_a_commit_is_merged_by_the_same_rules() {
    use klenba_client::sync::apply::Applier;
    use klenba_client::sync::plan::{PlanInput, match_local, plan};
    use klenba_client::sync::scan::{disk_path, read_content, scan};
    use klenba_client::sync::state::{State, state_path};
    use klenba_core::EntryId;

    let (_server, a, b) = two_computers().await;
    a.write("x.txt", "x");
    a.synced().await;
    b.synced().await;

    // The desktop edits and plans against what it last pulled; the laptop commits first.
    b.write("x.txt", "x, desktop");
    a.write("x.txt", "x, laptop");
    a.synced().await;

    let (session, keys) = b.namespace_keys().await;
    let keys = std::sync::Arc::new(keys);
    let state = State::open(&state_path(&b.paths)).await.unwrap();
    let synced = state.synced().await.unwrap();
    let remote = state.remote().await.unwrap();
    let found = scan(&b.folder).unwrap();
    let mut matched = match_local(&found.items, &synced, &mut EntryId::random);
    for (id, path) in &matched.needs_content {
        let (content, fingerprint) = read_content(&disk_path(&b.folder, path), &keys)
            .unwrap()
            .unwrap();
        let view = matched.local.get_mut(id).unwrap();
        view.node.content = Some(content);
        view.fingerprint = fingerprint;
    }
    let stale = plan(
        PlanInput {
            local: matched.local,
            synced: &synced,
            remote: &remote,
            device: "desktop",
            date: "2026-09-29",
            held: Default::default(),
        },
        &mut EntryId::random,
    )
    .unwrap();
    let mut applier = Applier {
        root: &b.folder,
        client: &session.client,
        namespace: session.config.namespace_id,
        keys: &keys,
        state: &state,
        synced,
        slots: klenba_client::sync::transfer::slots(),
        stop_after: None,
        actions: 0,
        after_action: None,
        meter: std::sync::Arc::new(klenba_client::sync::meter::Meter::off()),
    };
    let applied = applier.apply(&stale).await.unwrap();
    assert_eq!(
        applied.raced, 1,
        "the server refuses the update made from a stale view"
    );
    drop(applier);
    state.close().await;

    let report = b.synced().await;
    let copy = format!("x (conflicted copy, desktop {}).txt", today());
    assert_eq!(report.conflicts, vec![copy.clone()]);
    assert_eq!(b.read("x.txt"), "x, laptop");
    assert_eq!(b.read(&copy), "x, desktop");
    a.synced().await;
    assert_eq!(a.tree(), b.tree());
}

/// Syncs `c` one step at a time, as `klenba sync` does: pulls, scans, reads what changed,
/// and plans. Then runs `between`, and applies the plan, so that a test can change the
/// folder at that point.
async fn sync_by_hand(c: &Computer, between: impl FnOnce()) -> klenba_client::sync::apply::Applied {
    sync_by_hand_with(c, between, None).await
}

/// As `sync_by_hand`, with `after_action` called after each of the run's actions.
async fn sync_by_hand_with<'c>(
    c: &'c Computer,
    between: impl FnOnce(),
    after_action: Option<Box<dyn FnMut(usize) + Send + Sync + 'c>>,
) -> klenba_client::sync::apply::Applied {
    use klenba_client::sync::apply::Applier;
    use klenba_client::sync::plan::{PlanInput, match_local, plan};
    use klenba_client::sync::pull::pull;
    use klenba_client::sync::scan::{disk_path, read_content, scan};
    use klenba_client::sync::state::{State, state_path};
    use klenba_core::EntryId;

    let (session, keys) = c.namespace_keys().await;
    let keys = std::sync::Arc::new(keys);
    let namespace = session.config.namespace_id;
    let state = State::open(&state_path(&c.paths)).await.unwrap();
    pull(&session.client, namespace, &keys, &state)
        .await
        .unwrap();
    let synced = state.synced().await.unwrap();
    let remote = state.remote().await.unwrap();
    let found = scan(&c.folder).unwrap();
    let mut matched = match_local(&found.items, &synced, &mut EntryId::random);
    for (id, path) in &matched.needs_content {
        let (content, fingerprint) = read_content(&disk_path(&c.folder, path), &keys)
            .unwrap()
            .unwrap();
        let view = matched.local.get_mut(id).unwrap();
        view.node.content = Some(content);
        view.fingerprint = fingerprint;
    }
    let planned = plan(
        PlanInput {
            local: matched.local,
            synced: &synced,
            remote: &remote,
            device: "laptop",
            date: "2026-10-02",
            held: Default::default(),
        },
        &mut EntryId::random,
    )
    .unwrap();
    between();
    let mut applier = Applier {
        root: &c.folder,
        client: &session.client,
        namespace,
        keys: &keys,
        state: &state,
        synced,
        slots: klenba_client::sync::transfer::slots(),
        stop_after: None,
        actions: 0,
        after_action,
        meter: std::sync::Arc::new(klenba_client::sync::meter::Meter::off()),
    };
    let applied = applier.apply(&planned).await.unwrap();
    drop(applier);
    state.close().await;
    applied
}

/// A file that changes between being read and being uploaded, keeping its size: the
/// chunk read back no longer has the planned ID, so nothing of it is committed, and the
/// next sync sends what it holds now.
#[tokio::test]
async fn a_file_changed_before_its_upload_waits_for_the_next_sync() {
    let (_server, a, b) = two_computers().await;
    a.synced().await;
    a.write("notes.txt", "first version");
    // Same length, other bytes.
    let applied = sync_by_hand(&a, || a.write("notes.txt", "other version")).await;
    assert_eq!(applied.uploaded, 0);
    assert!(
        applied
            .skipped
            .iter()
            .any(|s| s.why.contains("changed while syncing")),
        "{:?}",
        applied.skipped
    );

    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("notes.txt"), "other version");
}

/// A new file found while still empty, as a program creates it, and written just after:
/// the empty file may go up, and the text with the next sync.
#[tokio::test]
async fn a_file_written_just_after_it_was_found_is_synced_next_time() {
    let (_server, a, b) = two_computers().await;
    a.synced().await;
    a.write("new.txt", "");
    sync_by_hand(&a, || a.write("new.txt", "written after the scan")).await;

    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("new.txt"), "written after the scan");
}

/// A synced file edited after the scan found it unchanged: the run has nothing to do for
/// it, and the next one uploads the edit.
#[tokio::test]
async fn a_file_edited_after_the_scan_is_synced_next_time() {
    let (_server, a, b) = two_computers().await;
    a.write("notes.txt", "first version");
    a.synced().await;
    b.synced().await;
    sync_by_hand(&a, || a.write("notes.txt", "edited after the scan")).await;

    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("notes.txt"), "edited after the scan");
}

/// A new file whose content the server already has, edited before its commit: the upload
/// has no chunk to read from it, and the next sync uploads the edit.
#[tokio::test]
async fn a_copy_edited_before_its_commit_is_synced_next_time() {
    let (_server, a, b) = two_computers().await;
    a.write("notes.txt", "the same text");
    a.synced().await;
    a.write("copy.txt", "the same text");
    sync_by_hand(&a, || a.write("copy.txt", "the copy, edited")).await;

    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("copy.txt"), "the copy, edited");
}

/// A new file edited right after its commit, before the run records it: the next sync
/// uploads the edit.
#[tokio::test]
async fn a_file_edited_after_its_upload_is_synced_next_time() {
    let (_server, a, b) = two_computers().await;
    a.synced().await;
    a.write("up.txt", "uploaded first");
    // The commit is the run's only action.
    let edit = Box::new(|n: usize| {
        if n == 1 {
            a.write("up.txt", "edited after the upload");
        }
    });
    let applied = sync_by_hand_with(&a, || {}, Some(edit)).await;
    assert_eq!(applied.uploaded, 1);

    a.synced().await;
    b.synced().await;
    assert_eq!(b.read("up.txt"), "edited after the upload");
}

/// A file edited right after a sync downloads it, before the run records it: the edit is
/// not taken for the downloaded content, and the next sync uploads it.
#[tokio::test]
async fn a_file_edited_just_after_its_download_is_synced_next_time() {
    let (_server, a, b) = two_computers().await;
    b.synced().await;
    a.write("down.txt", "from the laptop");
    a.synced().await;
    // The download's rename is the run's only action.
    let edit = Box::new(|n: usize| {
        if n == 1 {
            b.write("down.txt", "edited just after the download");
        }
    });
    let applied = sync_by_hand_with(&b, || {}, Some(edit)).await;
    assert_eq!(applied.downloaded, 1);

    b.synced().await;
    a.synced().await;
    assert_eq!(a.read("down.txt"), "edited just after the download");
}

#[tokio::test]
async fn small_deletions_proceed_without_asking() {
    let (_server, a, b) = two_computers().await;
    for i in 0..5 {
        a.write(&format!("f{i}.txt"), "content");
    }
    a.synced().await;
    b.synced().await;
    a.remove("f0.txt");
    a.remove("f1.txt");
    assert_eq!(a.synced().await.deleted_there, 2);
    assert_eq!(b.synced().await.deleted_here, 2);
    assert_eq!(b.tree().len(), 3);
}

#[tokio::test]
async fn an_unmounted_drive_is_refused() {
    let (_server, a, b) = two_computers().await;
    a.write("keep.txt", "keep me");
    a.synced().await;
    b.synced().await;

    // The drive is gone: an empty directory stands at the folder's path.
    std::fs::rename(&a.folder, a.folder.with_file_name("Klenba-on-the-drive")).unwrap();
    std::fs::create_dir(&a.folder).unwrap();
    let refused = a.sync().await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Folder);
    assert!(
        refused
            .to_string()
            .contains("not the folder synced last time"),
        "{refused}"
    );
    b.synced().await;
    assert_eq!(
        b.tree(),
        tree(&[("keep.txt", "keep me")]),
        "nothing deleted on the server"
    );
}

#[tokio::test]
async fn a_tampered_entry_is_left_alone_and_the_rest_applied() {
    use klenba_client::sync::state::{State, state_path};
    use klenba_core::metadata::EntryKind;
    use klenba_protocol::{Op, OpResult};

    let (_server, a, b) = two_computers().await;
    a.write("x.txt", "x");
    a.synced().await;
    b.synced().await;

    // Someone with access to the server rewrites x.txt's metadata with garbage.
    let (session, _keys) = a.namespace_keys().await;
    let state = State::open(&state_path(&a.paths)).await.unwrap();
    let x = state
        .synced()
        .await
        .unwrap()
        .into_values()
        .find(|s| s.node.name == "x.txt")
        .unwrap();
    state.close().await;
    let op = Op::Update {
        entry_id: x.node.id,
        base_rev: x.rev,
        kind: EntryKind::File,
        encrypted_metadata: vec![0x01; 80],
        chunks: x
            .node
            .content
            .unwrap()
            .chunks
            .into_iter()
            .map(Into::into)
            .collect(),
    };
    let results = session
        .client
        .commit(session.config.namespace_id, vec![op])
        .await
        .unwrap();
    assert!(matches!(results[0], OpResult::Ok { .. }));
    a.write("y.txt", "y");
    a.synced().await;

    let report = b.synced().await;
    assert_eq!(report.unreadable, 1);
    assert!(
        report
            .lines(false)
            .iter()
            .any(|l| l.contains("could not be read")),
        "{:?}",
        report.lines(false)
    );
    assert_eq!(b.tree(), tree(&[("x.txt", "x"), ("y.txt", "y")]));
}

#[tokio::test]
async fn a_file_still_being_written_waits_for_a_later_run() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    let (_server, a, b) = two_computers().await;
    let path = a.path("download.bin");
    std::fs::create_dir_all(&a.folder).unwrap();
    std::fs::write(&path, vec![b'z'; 24 << 20]).unwrap();

    // A browser still writing it: its mtime keeps moving while the sync reads it.
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let (done, path) = (done.clone(), path.clone());
        std::thread::spawn(move || {
            let file = std::fs::File::options().append(true).open(path).unwrap();
            let mut tick = 0;
            while !done.load(Ordering::Relaxed) {
                tick += 1;
                let when =
                    UNIX_EPOCH + Duration::from_secs(1_700_000_000) + Duration::from_micros(tick);
                file.set_times(std::fs::FileTimes::new().set_modified(when))
                    .unwrap();
            }
        })
    };
    let mut busy = false;
    for _ in 0..5 {
        let report = a.sync().await.unwrap();
        if report.busy == ["download.bin"] {
            assert_eq!(report.uploaded, 0);
            busy = true;
            break;
        }
    }
    done.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert!(busy, "the file was never seen changing while read");
    b.synced().await;
    assert!(
        b.tree().is_empty(),
        "nothing uploaded while it was being written"
    );

    assert_eq!(a.synced().await.uploaded, 1);
    b.synced().await;
    assert_eq!(
        std::fs::read(b.path("download.bin")).unwrap().len(),
        24 << 20
    );
}

#[tokio::test]
async fn status_shows_the_background_sync() {
    use klenba_client::sync::lock::take_daemon_lock;
    use klenba_client::sync::status::{self, DaemonState, DaemonStatus};

    let (_server, a, _b) = two_computers().await;
    let status_of = |c: &Computer| {
        let (paths, store) = (c.paths.clone(), c.store());
        async move {
            let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
            klenba_client::account::status(&paths, &mut quiet, store, false)
                .await
                .unwrap();
            quiet.transcript()
        }
    };

    let said = status_of(&a).await;
    assert!(said.contains("Background sync: not running"), "{said}");
    assert!(said.contains("klenba start"), "{said}");

    // A daemon paused on a mass deletion.
    let _daemon = take_daemon_lock(&a.paths).unwrap().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    status::write(
        &a.paths,
        &DaemonStatus {
            state: DaemonState::Paused,
            since: now,
            reason: Some(
                "this sync would delete 40 files and folders; run `klenba sync --allow-deletes` to go ahead"
                    .into(),
            ),
            last_success: Some(now - 300),
            not_synced: Vec::new(),
            notes: Vec::new(),
            version: Some(env!("KLENBA_COMMIT").into()),
        },
    )
    .unwrap();
    let said = status_of(&a).await;
    assert!(said.contains("Background sync: paused since"), "{said}");
    assert!(said.contains("klenba sync --allow-deletes"), "{said}");
}

#[tokio::test]
async fn logging_out_stops_the_background_service() {
    use klenba_client::daemon::service::{self, Platform, Runner, Setup};

    #[derive(Default)]
    struct Fake(Vec<String>);
    impl Runner for Fake {
        fn run(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
            self.0.push(format!("{program} {}", args.join(" ")));
            Ok(String::new())
        }
    }

    let (_server, a, _b) = two_computers().await;
    let home = a.folder.with_file_name("home-for-services");
    let setup = Setup {
        platform: Platform::Linux,
        home: home.clone(),
        xdg_config: None,
        exe: "/usr/bin/klenba".into(),
        klenba_home: None,
    };
    service::start(&a.paths, &setup, &mut Fake::default()).unwrap();
    assert!(setup.service_file().exists());

    let mut fake = Fake::default();
    let mut quiet = ScriptedPrompt::new(|_: &str, _: &[String]| None);
    klenba_client::account::logout_with(&a.paths, &mut quiet, a.store(), false, &mut fake)
        .await
        .unwrap();
    assert!(
        fake.0
            .contains(&"systemctl --user disable --now klenba.service".to_owned()),
        "{:?}",
        fake.0
    );
    assert!(!setup.service_file().exists(), "the service is removed");
    assert!(service::installed(&a.paths).is_none());
    assert!(quiet.transcript().contains("Background sync stopped"));
}
