//! What `klenba history` prints, and how a path on the command line becomes a path below
//! the synced folder.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use klenba_core::metadata::EntryKind;
use klenba_protocol::DeviceId;

use super::model::{Body, Revision};
use super::plan::{Target, shown};
use super::timeline::{Counts, timeline};
use super::versions::{NoteKind, file_history, kind_at};
use crate::account::format_size;
use crate::error::{Error, Result};

/// How many lines `klenba history` shows without `--all`.
pub const SHOWN_BY_DEFAULT: usize = 20;

/// `arg` (absolute, or relative to `cwd`) as names below `folder`. It need not exist; the
/// part that does is resolved through links, as the folder is, except its last name: a
/// link in the folder is not synced, so it names its own path, not what it points to.
pub fn below_folder(folder: &Path, cwd: &Path, arg: &Path) -> Result<Vec<String>> {
    let outside = || {
        Error::usage(format!(
            "{} is not inside your klenba folder ({})",
            arg.display(),
            folder.display()
        ))
    };
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    // Resolve `.` and `..` by name, then links in the part that exists.
    let mut absolute = PathBuf::new();
    for part in cwd.join(arg).components() {
        match part {
            Component::ParentDir => {
                absolute.pop();
            }
            Component::CurDir => {}
            other => absolute.push(other),
        }
    }
    let resolve = |path: &Path| {
        let mut existing = path.to_owned();
        let mut rest = Vec::new();
        let resolved = loop {
            if let Ok(real) = std::fs::canonicalize(&existing) {
                break real;
            }
            match (existing.file_name(), existing.parent()) {
                (Some(name), Some(parent)) => {
                    rest.push(name.to_owned());
                    existing = parent.to_owned();
                }
                _ => break existing,
            }
        };
        rest.iter().rev().fold(resolved, |p, name| p.join(name))
    };
    let own = match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => resolve(parent).join(name),
        _ => resolve(&absolute),
    };
    // The folder itself, named through a link to it, resolves only in full.
    let full = resolve(&absolute);
    let relative = own
        .strip_prefix(&folder)
        .or_else(|_| full.strip_prefix(&folder))
        .map_err(|_| outside())?;
    relative
        .components()
        .map(|c| match c {
            Component::Normal(name) => name
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::usage(format!("{} is not valid UTF-8", arg.display()))),
            _ => Err(outside()),
        })
        .collect()
}

/// Who saved something: the computer's name, if it is still signed in.
fn who(device: Option<DeviceId>, names: &HashMap<DeviceId, String>) -> String {
    match device {
        None => "unknown".into(),
        Some(d) => names
            .get(&d)
            .cloned()
            .unwrap_or_else(|| format!("a removed computer ({})", &d.to_hex()[..8])),
    }
}

/// One line of `klenba history <path>`: its columns, and what a restore from it would put
/// back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub seq: u64,
    pub cells: Vec<String>,
    /// Where a restore from this line goes: none for a rename or a deletion.
    pub target: Option<Target>,
}

/// What `klenba history <path>` lists, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries {
    pub header: String,
    pub rows: Vec<Row>,
}

/// Lines of columns, cut to the default length unless `all`.
fn table(entries: Entries, all: bool, path: &[String]) -> Vec<String> {
    let Entries { header, rows } = entries;
    let mut rows: Vec<(u64, Vec<String>)> = rows.into_iter().map(|r| (r.seq, r.cells)).collect();
    rows.sort_by_key(|(seq, _)| std::cmp::Reverse(*seq));
    let hidden = if all {
        0
    } else {
        rows.len().saturating_sub(SHOWN_BY_DEFAULT)
    };
    rows.truncate(rows.len() - hidden);
    let columns = rows.first().map_or(0, |(_, r)| r.len());
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            rows.iter()
                .map(|(_, r)| r[c].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut lines = vec![header];
    for (_, row) in &rows {
        let mut line = String::from(" ");
        for (c, cell) in row.iter().enumerate() {
            let pad = widths[c] - cell.chars().count();
            if c + 1 == row.len() {
                line.push_str(&format!(" {cell}"));
            } else if c == 0 {
                line.push_str(&format!(" {}{cell} ", " ".repeat(pad)));
            } else {
                line.push_str(&format!(" {cell}{} ", " ".repeat(pad)));
            }
        }
        lines.push(line.trim_end().to_owned());
    }
    if hidden > 0 {
        let arg = if path.is_empty() {
            String::new()
        } else {
            format!(" {}", path.join("/"))
        };
        lines.push(format!(
            "  ... and {hidden} earlier; `klenba history{arg} --all` shows them all"
        ));
    }
    lines
}

fn counted(counts: &Counts, one: &str, many: &str) -> String {
    [
        (counts.added, "added"),
        (counts.changed, "changed"),
        (counts.moved, "moved"),
        (counts.deleted, "deleted"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, verb)| format!("{verb} {n} {}", if *n == 1 { one } else { many }))
    .collect::<Vec<_>>()
    .join(", ")
}

/// What `klenba history <path>` lists: a file's versions, or a folder's changes, newest
/// first, each with where a restore from it would go.
pub fn entries(
    history: &[Revision],
    path: &[String],
    names: &HashMap<DeviceId, String>,
    time: &dyn Fn(i64) -> String,
) -> Result<Entries> {
    let mut rows = Vec::new();
    let header = match kind_at(history, path) {
        None => {
            return Err(Error::usage(format!(
                "nothing has ever been at {}",
                shown(path)
            )));
        }
        Some(EntryKind::File) => {
            let found = file_history(history, path).expect("a file was there");
            let last = found.versions.len();
            for v in &found.versions {
                let r = &v.revision;
                let what = match &r.body {
                    Body::Live { content, .. } => {
                        format_size(content.as_ref().map_or(0, |c| c.size))
                    }
                    _ => "could not be read".into(),
                };
                let mark = if found.current == Some(v.number) {
                    "  (current)"
                } else if found.current.is_none() && v.number == last {
                    "  (last)"
                } else {
                    ""
                };
                rows.push(Row {
                    seq: r.seq,
                    cells: vec![
                        format!("v{}", v.number),
                        time(r.saved_at),
                        who(r.device, names),
                        format!("{what}{mark}"),
                    ],
                    target: Some(Target::Version(v.number)),
                });
            }
            for n in &found.notes {
                let what = match &n.what {
                    NoteKind::Moved(to) => format!("renamed or moved to {}", to.join("/")),
                    NoteKind::Deleted => "deleted".into(),
                };
                rows.push(Row {
                    seq: n.seq,
                    cells: vec![String::new(), time(n.saved_at), who(n.device, names), what],
                    target: None,
                });
            }
            format!("Versions of {}, newest first:", shown(path))
        }
        Some(EntryKind::Dir) => {
            let moments = timeline(history, path);
            if moments.is_empty() {
                return Ok(Entries {
                    header: format!("Nothing has changed in {} yet.", shown(path)),
                    rows,
                });
            }
            for m in &moments {
                let what = if m.files.is_empty() {
                    counted(&m.folders, "folder", "folders")
                } else {
                    counted(&m.files, "file", "files")
                };
                rows.push(Row {
                    seq: m.last_seq,
                    cells: vec![time(m.minute), who(m.device, names), what],
                    target: Some(Target::Before(m.minute)),
                });
            }
            format!("Changes in {}, newest first:", shown(path))
        }
    };
    rows.sort_by_key(|r| std::cmp::Reverse(r.seq));
    Ok(Entries { header, rows })
}

/// The lines `klenba history <path> --all` prints for `entries`: the header, then one
/// line per row, in the same order as the rows.
pub fn lines(entries: &Entries, path: &[String]) -> Vec<String> {
    table(entries.clone(), true, path)
}

/// What `klenba history <path>` prints: a file's versions, or a folder's changes.
pub fn listing(
    history: &[Revision],
    path: &[String],
    names: &HashMap<DeviceId, String>,
    time: &dyn Fn(i64) -> String,
    all: bool,
) -> Result<Vec<String>> {
    Ok(table(entries(history, path, names, time)?, all, path))
}

#[cfg(test)]
mod tests {
    use klenba_core::EntryId;

    use super::*;
    use crate::history::tree::tests::{deleted, dir, file, id};
    use crate::time::format_in;

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn utc(t: i64) -> String {
        format_in(&chrono::Utc, t, "%Y-%m-%d %H:%M")
    }

    fn on(device: u8, mut r: Revision) -> Revision {
        r.device = Some(DeviceId::from_bytes([device; 16]));
        r
    }

    fn names() -> HashMap<DeviceId, String> {
        HashMap::from([(DeviceId::from_bytes([1; 16]), "omarchy".to_owned())])
    }

    #[test]
    fn a_file_listing() {
        let h = vec![
            on(1, dir(1, 1, EntryId::ROOT, "docs")),
            on(1, file(2, 2, id(1), "report.pdf", 1_000)),
            on(2, file(3, 2, id(1), "report.pdf", 2_048)),
            on(1, deleted(4, 2, id(1))),
        ];
        let lines = listing(&h, &path(&["docs", "report.pdf"]), &names(), &utc, false).unwrap();
        assert_eq!(
            lines,
            vec![
                "Versions of docs/report.pdf, newest first:",
                "      1970-01-01 00:06  omarchy                        deleted",
                "  v2  1970-01-01 00:05  a removed computer (02020202)  2.0 KiB  (last)",
                "  v1  1970-01-01 00:03  omarchy                        1000 B",
            ]
        );
    }

    #[test]
    fn a_folder_listing_and_the_limit() {
        let mut h = vec![on(1, dir(1, 1, EntryId::ROOT, "docs"))];
        for n in 0..30u8 {
            let mut r = on(
                1,
                file(2 + u64::from(n), 10 + n, id(1), &format!("f{n}"), 1),
            );
            r.saved_at = 60 * i64::from(n);
            h.push(r);
        }
        let lines = listing(&h, &path(&["docs"]), &names(), &utc, false).unwrap();
        assert_eq!(lines[0], "Changes in docs, newest first:");
        assert_eq!(lines[1], "  1970-01-01 00:29  omarchy  added 1 file");
        assert_eq!(lines.len(), 1 + SHOWN_BY_DEFAULT + 1);
        assert_eq!(
            lines.last().unwrap(),
            "  ... and 10 earlier; `klenba history docs --all` shows them all"
        );
        assert_eq!(
            listing(&h, &path(&["docs"]), &names(), &utc, true)
                .unwrap()
                .len(),
            31
        );
        assert!(listing(&h, &path(&["gone"]), &names(), &utc, false).is_err());
    }

    #[test]
    fn paths_on_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Klenba");
        std::fs::create_dir_all(folder.join("docs")).unwrap();
        let names = |cwd: &Path, arg: &str| below_folder(&folder, cwd, Path::new(arg));
        assert_eq!(
            names(&folder, "docs/gone.txt").unwrap(),
            path(&["docs", "gone.txt"])
        );
        assert_eq!(
            names(&folder.join("docs"), "../docs/./a").unwrap(),
            path(&["docs", "a"])
        );
        assert_eq!(names(dir.path(), "Klenba").unwrap(), Vec::<String>::new());
        let absolute = folder.join("new/deep/file");
        assert_eq!(
            names(dir.path(), absolute.to_str().unwrap()).unwrap(),
            path(&["new", "deep", "file"])
        );
        let err = names(dir.path(), "elsewhere.txt").unwrap_err();
        assert!(
            err.to_string().contains("not inside your klenba folder"),
            "{err}"
        );
        assert!(names(&folder, "../escape").is_err());
        // Through a link to the folder.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        assert_eq!(names(&link, "docs/x").unwrap(), path(&["docs", "x"]));
        assert_eq!(
            names(dir.path(), link.to_str().unwrap()).unwrap(),
            Vec::<String>::new()
        );
        // A link in the folder names itself, not what it points to: it is not synced, so
        // its history is that of what was synced at its path.
        std::os::unix::fs::symlink("/etc/hostname", folder.join("out")).unwrap();
        assert_eq!(names(&folder, "out").unwrap(), path(&["out"]));
        std::os::unix::fs::symlink(folder.join("docs"), folder.join("in")).unwrap();
        assert_eq!(names(&folder, "in").unwrap(), path(&["in"]));
        assert_eq!(names(&folder, "in/a").unwrap(), path(&["docs", "a"]));
    }
}
