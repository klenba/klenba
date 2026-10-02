use super::*;
use crate::history::tree::tests::{deleted, dir, file, id};

fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// A file revision with the same content and time as `file(.., size)` at `mtime`.
fn file_at(seq: u64, n: u8, parent: EntryId, name: &str, size: u64, mtime: i64) -> Revision {
    let mut r = file(seq, n, parent, name, size);
    if let Body::Live { mtime_ns, .. } = &mut r.body {
        *mtime_ns = mtime;
    }
    r
}

fn content_of(step: &Step) -> (u64, i64) {
    let restored = match step {
        Step::PutBack { restored, .. } | Step::BringBack { restored, .. } => restored,
    };
    (
        restored.content.as_ref().map_or(0, |c| c.size),
        restored.mtime_ns,
    )
}

fn paths(plan: &Plan) -> Vec<String> {
    plan.steps
        .iter()
        .map(|s| match s {
            Step::PutBack { path, .. } => format!("put {}", path.join("/")),
            Step::BringBack { path, .. } => format!("bring {}", path.join("/")),
        })
        .collect()
}

/// Revision n was saved at n * 100 seconds.
fn plan_of(h: &[Revision], p: &[&str], target: Target) -> Plan {
    plan(h, &path(p), target, 7).unwrap()
}

#[test]
fn an_earlier_version_is_put_back_in_place() {
    let h = vec![
        file(1, 1, EntryId::ROOT, "report.pdf", 10),
        file(2, 1, EntryId::ROOT, "report.pdf", 20),
    ];
    let p = plan_of(&h, &["report.pdf"], Target::Version(1));
    assert_eq!(paths(&p), vec!["put report.pdf"]);
    let Step::PutBack {
        id: at, base_rev, ..
    } = &p.steps[0]
    else {
        unreachable!()
    };
    assert_eq!(
        (*at, *base_rev),
        (id(1), 2),
        "the file there now, at its revision"
    );
    assert_eq!(
        content_of(&p.steps[0]),
        (10, 1),
        "version 1's content and time"
    );
    assert_eq!(p.summary.put_back.len(), 1);
}

#[test]
fn already_as_it_was() {
    let h = vec![
        file(1, 1, EntryId::ROOT, "report.pdf", 10),
        file(2, 1, EntryId::ROOT, "report.pdf", 20),
    ];
    let p = plan_of(&h, &["report.pdf"], Target::Version(2));
    assert!(p.steps.is_empty());
    assert_eq!(p.summary, Summary::default());
}

#[test]
fn a_deleted_file_comes_back_with_its_folder() {
    let h = vec![
        dir(1, 1, EntryId::ROOT, "docs"),
        file(2, 2, id(1), "report.pdf", 10),
        deleted(3, 2, id(1)),
        Revision {
            kind: EntryKind::Dir,
            ..deleted(4, 1, EntryId::ROOT)
        },
    ];
    let p = plan_of(&h, &["docs", "report.pdf"], Target::Last);
    assert_eq!(paths(&p), vec!["bring docs", "bring docs/report.pdf"]);
    let (
        Step::BringBack { id: folder, .. },
        Step::BringBack {
            parent, restored, ..
        },
    ) = (&p.steps[0], &p.steps[1])
    else {
        unreachable!()
    };
    assert_eq!(parent, folder, "the file goes in the folder brought back");
    assert_ne!(*folder, id(1), "a deleted entry's ID cannot be used again");
    assert_eq!(
        (restored.name.as_str(), content_of(&p.steps[1])),
        ("report.pdf", (10, 2))
    );
    assert_eq!(
        (p.summary.brought_back.len(), p.summary.folders.len()),
        (1, 1)
    );
}

#[test]
fn a_folder_after_a_mass_deletion() {
    let mut h = vec![dir(1, 1, EntryId::ROOT, "Photos")];
    let mut seq = 2;
    let ids: Vec<EntryId> = (0..212u16)
        .map(|i| {
            let mut bytes = [9u8; 16];
            bytes[..2].copy_from_slice(&i.to_be_bytes());
            EntryId::from_bytes(bytes)
        })
        .collect();
    for (i, entry) in ids.iter().enumerate() {
        let mut r = file(seq, 0, id(1), &format!("p{i:03}.jpg"), i as u64);
        r.id = *entry;
        h.push(r);
        seq += 1;
    }
    let before_deleting = seq as i64 * 100;
    for entry in &ids {
        let mut r = deleted(seq, 0, id(1));
        r.id = *entry;
        h.push(r);
        seq += 1;
    }
    let p = plan_of(&h, &["Photos"], Target::Before(before_deleting));
    assert_eq!(p.summary.brought_back.len(), 212);
    assert_eq!(p.steps.len(), 212, "Photos itself is still there");
    assert!(
        p.steps
            .iter()
            .all(|s| matches!(s, Step::BringBack { parent, .. } if *parent == id(1)))
    );
    // The same from the root of the folder.
    let from_root = plan_of(&h, &[], Target::Before(before_deleting));
    assert_eq!(from_root.summary.brought_back.len(), 212);
}

#[test]
fn newer_files_are_left_alone() {
    let mut h = vec![
        dir(1, 1, EntryId::ROOT, "Photos"),
        file(2, 2, id(1), "old.jpg", 1),
    ];
    for n in 0..12u8 {
        h.push(file(
            3 + u64::from(n),
            10 + n,
            id(1),
            &format!("new{n}.jpg"),
            1,
        ));
    }
    let p = plan_of(&h, &["Photos"], Target::Before(300));
    assert!(p.steps.is_empty(), "{:?}", paths(&p));
    assert_eq!(p.summary.left_alone, 12);
}

#[test]
fn a_moved_file_comes_back_as_a_copy() {
    let h = vec![
        dir(1, 1, EntryId::ROOT, "Photos"),
        file_at(2, 2, id(1), "x.jpg", 5, 50),
        file_at(3, 2, EntryId::ROOT, "x.jpg", 5, 50),
    ];
    let p = plan_of(&h, &["Photos"], Target::Before(300));
    assert_eq!(paths(&p), vec!["bring Photos/x.jpg"]);
    let Step::BringBack { id: copy, .. } = &p.steps[0] else {
        unreachable!()
    };
    assert_ne!(*copy, id(2), "a new entry: the moved one stays where it is");
}

#[test]
fn a_folder_where_a_file_was() {
    let h = vec![
        dir(1, 1, EntryId::ROOT, "Photos"),
        file(2, 2, id(1), "x", 5),
        deleted(3, 2, id(1)),
        dir(4, 3, id(1), "x"),
    ];
    let p = plan_of(&h, &["Photos"], Target::Before(300));
    assert!(p.steps.is_empty());
    assert_eq!(
        p.summary.cannot,
        vec![(path(&["Photos", "x"]), FILE_WHERE_FOLDER)]
    );
}

#[test]
fn a_file_where_a_folder_was() {
    let h = vec![
        dir(1, 1, EntryId::ROOT, "Photos"),
        dir(2, 2, id(1), "sub"),
        file(3, 3, id(2), "y.jpg", 5),
        deleted(4, 3, id(2)),
        Revision {
            kind: EntryKind::Dir,
            ..deleted(5, 2, id(1))
        },
        file(6, 4, id(1), "sub", 1),
    ];
    let p = plan_of(&h, &["Photos"], Target::Before(400));
    assert!(p.steps.is_empty(), "{:?}", paths(&p));
    assert_eq!(
        p.summary.cannot,
        vec![(path(&["Photos", "sub"]), FOLDER_WHERE_FILE)]
    );
}

#[test]
fn refusals() {
    let h = vec![
        dir(1, 1, EntryId::ROOT, "docs"),
        file(2, 2, id(1), "a.txt", 1),
    ];
    let err = |p: &[&str], t| plan(&h, &path(p), t, 0).unwrap_err().to_string();
    assert!(err(&["docs"], Target::Version(1)).contains("--at"));
    assert!(err(&["docs"], Target::Last).contains("--at"));
    assert!(err(&["docs", "a.txt"], Target::Last).contains("there now"));
    assert!(err(&["docs", "a.txt"], Target::Version(9)).contains("no version 9"));
    assert!(err(&["nothing"], Target::Last).contains("nothing has ever been"));
    assert!(err(&["docs"], Target::Before(100)).contains("nothing was at docs"));
}

#[test]
fn an_unreadable_version_is_not_restored() {
    let h = vec![
        file(1, 1, EntryId::ROOT, "a.txt", 1),
        Revision {
            body: Body::Unreadable,
            ..file(2, 1, EntryId::ROOT, "a.txt", 2)
        },
        file(3, 1, EntryId::ROOT, "a.txt", 3),
    ];
    let err = plan(&h, &path(&["a.txt"]), Target::Version(2), 0).unwrap_err();
    assert!(err.to_string().contains("could not be read"), "{err}");

    // Inside a folder: counted and left alone.
    let h = vec![
        dir(1, 1, EntryId::ROOT, "docs"),
        Revision {
            body: Body::Unreadable,
            ..file(2, 2, id(1), "?", 1)
        },
    ];
    assert_eq!(
        plan_of(&h, &["docs"], Target::Before(1000))
            .summary
            .unreadable,
        1
    );
}

#[test]
fn the_name_as_it_was() {
    // The same name in another case: kept as it was written then.
    let h = vec![
        file(1, 1, EntryId::ROOT, "Report.pdf", 1),
        file(2, 1, EntryId::ROOT, "report.pdf", 2),
    ];
    let p = plan_of(&h, &["report.pdf"], Target::Version(1));
    let Step::PutBack { restored, .. } = &p.steps[0] else {
        unreachable!()
    };
    assert_eq!(restored.name, "Report.pdf");

    // Renamed since: the file keeps the name at its path.
    let h = vec![
        file_at(1, 1, EntryId::ROOT, "draft.pdf", 1, 1),
        file_at(2, 1, EntryId::ROOT, "final.pdf", 1, 1),
        file(3, 1, EntryId::ROOT, "final.pdf", 2),
    ];
    let p = plan_of(&h, &["final.pdf"], Target::Version(1));
    let Step::PutBack { restored, .. } = &p.steps[0] else {
        unreachable!()
    };
    assert_eq!(restored.name, "final.pdf");
}

#[test]
fn new_ids_depend_on_where_the_history_stood() {
    let mut h = vec![
        file(1, 1, EntryId::ROOT, "a.txt", 1),
        deleted(2, 1, EntryId::ROOT),
    ];
    let first = plan_of(&h, &["a.txt"], Target::Last);
    assert_eq!(
        first,
        plan_of(&h, &["a.txt"], Target::Last),
        "the same plan twice"
    );
    h.push(dir(3, 9, EntryId::ROOT, "other"));
    let later = plan_of(&h, &["a.txt"], Target::Last);
    let id_of = |p: &Plan| match &p.steps[0] {
        Step::BringBack { id, .. } => *id,
        Step::PutBack { .. } => unreachable!(),
    };
    assert_ne!(id_of(&first), id_of(&later));
}
