//! Walking the folder, and reading a file's content when it may have changed.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use klenba_core::chunking::Chunker;
use klenba_core::envelope::OVERHEAD;
use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::EntryKind;
use klenba_core::naming;
use klenba_core::types::ChunkRef;

use super::model::{Content, Fingerprint};
use super::skipped::NotSynced;
use crate::error::{Error, Result};

/// The directory at the folder root that holds downloads in progress. Never synced.
pub const WORK_DIR: &str = ".klenba";

/// Names that are never synced and never reported.
pub fn is_ignored(name: &str, at_root: bool) -> bool {
    name == ".DS_Store"
        || name.starts_with("._")
        || name.ends_with(".swp")
        || name.starts_with("~$")
        || name == "Thumbs.db"
        || name == "desktop.ini"
        || (at_root && super::pull::is_work_dir(name))
}

/// A file or folder found in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalItem {
    /// Path components below the folder root, as spelled on disk.
    pub path: Vec<String>,
    pub kind: EntryKind,
    pub fingerprint: Fingerprint,
    pub exec: bool,
}

impl LocalItem {
    pub fn name(&self) -> &str {
        self.path.last().expect("items below the root have a name")
    }
}

/// Why an item was left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    InvalidName(String),
    Symlink,
    Special,
    Unreadable(String),
    /// It changed while being read; a later run will pick it up.
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    /// Its path components below the folder root, as spelled on disk; `None` when a name
    /// is not valid Unicode, so no synced entry can be there.
    pub components: Option<Vec<String>>,
    /// What it looked like, when the scan could look at it: a synced item renamed to a name
    /// that fails the rules is recognized by it.
    pub fingerprint: Option<Fingerprint>,
    pub reason: SkipReason,
}

impl Skipped {
    /// As a sync reports it: the path, and why.
    pub fn not_synced(&self) -> NotSynced {
        let why = match &self.reason {
            SkipReason::InvalidName(rule) => format!("not synced, {rule}"),
            SkipReason::Symlink => "not synced, symbolic links are not synced".to_owned(),
            SkipReason::Special => "not synced, not a regular file or folder".to_owned(),
            SkipReason::Unreadable(e) => format!("not synced, cannot be read ({e})"),
            SkipReason::Busy => "changing while being read; will sync next time".to_owned(),
        };
        NotSynced::new(self.path.clone(), why)
    }
}

/// Everything in the folder, and where the folder itself lives.
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub items: Vec<LocalItem>,
    pub skipped: Vec<Skipped>,
    /// The folder's device and inode: an unmounted drive shows up as a change here.
    pub identity: (u64, u64),
}

pub fn fingerprint(meta: &std::fs::Metadata) -> Fingerprint {
    Fingerprint {
        size: if meta.is_dir() { 0 } else { meta.len() },
        mtime_ns: meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
        inode: meta.ino(),
    }
}

pub fn is_executable(meta: &std::fs::Metadata) -> bool {
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

/// Walks the folder without following links. The folder must exist and be readable; a
/// folder below it that cannot be listed is skipped.
pub fn scan(root: &Path) -> Result<Scan> {
    let unreadable =
        |e: std::io::Error| Error::other(format!("cannot read {}: {e}", root.display()));
    let meta = std::fs::metadata(root).map_err(unreadable)?;
    let entries = list(root).map_err(unreadable)?;
    let mut scan = Scan {
        identity: (meta.dev(), meta.ino()),
        ..Scan::default()
    };
    walk(entries, &mut Vec::new(), &mut scan);
    Ok(scan)
}

/// A folder's entries, by name.
fn list(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

fn walk(entries: Vec<std::fs::DirEntry>, prefix: &mut Vec<String>, scan: &mut Scan) {
    for entry in entries {
        let raw_name = entry.file_name();
        let Some(name) = raw_name.to_str() else {
            let mut path = prefix.join("/");
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&raw_name.to_string_lossy());
            scan.skipped.push(Skipped {
                path,
                components: None,
                fingerprint: None,
                reason: SkipReason::InvalidName("the name is not valid Unicode".into()),
            });
            continue;
        };
        if is_ignored(name, prefix.is_empty()) {
            continue;
        }
        prefix.push(name.to_owned());
        visit(&entry, prefix, scan);
        prefix.pop();
    }
}

/// The item at `path`: found, skipped, or a folder found and walked.
fn visit(entry: &std::fs::DirEntry, path: &mut Vec<String>, scan: &mut Scan) {
    // Looked at before the name is checked, so that a synced item renamed to a name that
    // fails the rules is still known by its inode, size and modification time.
    let meta = match std::fs::symlink_metadata(entry.path()) {
        Ok(meta) => meta,
        Err(e) => return scan.skip(path, None, SkipReason::Unreadable(e.to_string())),
    };
    let found = Some(fingerprint(&meta));
    if let Err(problem) = naming::validate(path.last().expect("a name was pushed")) {
        return scan.skip(path, found, SkipReason::InvalidName(problem.to_string()));
    }
    let file_type = meta.file_type();
    let kind = if file_type.is_symlink() {
        return scan.skip(path, found, SkipReason::Symlink);
    } else if file_type.is_dir() {
        EntryKind::Dir
    } else if file_type.is_file() {
        EntryKind::File
    } else {
        return scan.skip(path, found, SkipReason::Special);
    };
    // A folder that cannot be listed is skipped whole: nothing below it is known.
    let entries = match kind {
        EntryKind::Dir => match list(&entry.path()) {
            Ok(entries) => Some(entries),
            Err(e) => return scan.skip(path, found, SkipReason::Unreadable(e.to_string())),
        },
        _ => None,
    };
    scan.items.push(LocalItem {
        path: path.clone(),
        kind,
        fingerprint: fingerprint(&meta),
        exec: is_executable(&meta),
    });
    if let Some(entries) = entries {
        walk(entries, path, scan);
    }
}

impl Scan {
    fn skip(&mut self, path: &[String], fingerprint: Option<Fingerprint>, reason: SkipReason) {
        self.skipped.push(Skipped {
            path: path.join("/"),
            components: Some(path.to_vec()),
            fingerprint,
            reason,
        });
    }
}

/// The file's path on disk.
pub fn disk_path(root: &Path, path: &[String]) -> PathBuf {
    path.iter().fold(root.to_path_buf(), |p, part| p.join(part))
}

/// A file's content, or `None` if it changed while being read (busy).
pub fn read_content(path: &Path, keys: &NamespaceKeys) -> Result<Option<(Content, Fingerprint)>> {
    let unreadable =
        |e: std::io::Error| Error::other(format!("cannot read {}: {e}", path.display()));
    let before = std::fs::symlink_metadata(path).map_err(unreadable)?;
    let mut file = std::fs::File::open(path).map_err(unreadable)?;
    let mut chunker = Chunker::new(keys);
    let mut chunks = Vec::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(unreadable)?;
        if n == 0 {
            break;
        }
        chunker.update(&buf[..n], |c| chunks.push(chunk_ref(&c)));
    }
    chunker.finish(|c| chunks.push(chunk_ref(&c)));
    let after = std::fs::symlink_metadata(path).map_err(unreadable)?;
    let (fp_before, fp_after) = (fingerprint(&before), fingerprint(&after));
    let size: u64 = chunks
        .iter()
        .map(|c: &ChunkRef| u64::from(c.encrypted_len) - OVERHEAD as u64)
        .sum();
    if !stable(fp_before, fp_after, size) {
        return Ok(None);
    }
    Ok(Some((
        Content {
            size,
            exec: is_executable(&after),
            chunks,
        },
        fp_after,
    )))
}

/// Whether a file stayed put while it was read: same fingerprint before and after, and
/// the bytes read add up to its size.
pub fn stable(before: Fingerprint, after: Fingerprint, bytes_read: u64) -> bool {
    before == after && bytes_read == after.size
}

fn chunk_ref(chunk: &klenba_core::chunking::Chunk) -> ChunkRef {
    ChunkRef {
        id: chunk.id,
        encrypted_len: (chunk.data.len() + OVERHEAD) as u32,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::sync::testing::test_keys;

    fn names(scan: &Scan) -> Vec<String> {
        scan.items.iter().map(|i| i.path.join("/")).collect()
    }

    #[test]
    fn walks_ignores_and_skips() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("docs/empty")).unwrap();
        std::fs::write(root.join("docs/report.pdf"), b"pdf").unwrap();
        std::fs::write(root.join("run.sh"), b"#!/bin/sh").unwrap();
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        for junk in [
            ".DS_Store",
            "._report.pdf",
            "notes.swp",
            "~$doc.docx",
            "Thumbs.db",
            "desktop.ini",
        ] {
            std::fs::write(root.join(junk), b"junk").unwrap();
        }
        std::fs::create_dir_all(root.join(".klenba/tmp")).unwrap();
        std::fs::write(root.join("docs/.klenba"), b"not the root one").unwrap();
        std::fs::write(root.join("notes:v2.txt"), b"colon").unwrap();
        std::fs::create_dir(root.join("bad?dir")).unwrap();
        std::fs::write(root.join("bad?dir/inside.txt"), b"hidden by its folder").unwrap();
        symlink(root.join("run.sh"), root.join("link")).unwrap();

        let scan = scan(root).unwrap();
        assert_eq!(
            names(&scan),
            vec![
                "docs",
                "docs/.klenba",
                "docs/empty",
                "docs/report.pdf",
                "run.sh"
            ]
        );
        let run = scan.items.iter().find(|i| i.path == ["run.sh"]).unwrap();
        assert!(run.exec);
        let skipped: Vec<(String, SkipReason)> = scan
            .skipped
            .iter()
            .map(|s| (s.path.clone(), s.reason.clone()))
            .collect();
        assert!(skipped.iter().any(|(p, r)| p == "notes:v2.txt"
            && matches!(r, SkipReason::InvalidName(m) if m.contains("':'"))));
        assert!(
            skipped
                .iter()
                .any(|(p, r)| p == "bad?dir" && matches!(r, SkipReason::InvalidName(_)))
        );
        assert!(
            skipped
                .iter()
                .any(|(p, r)| p == "link" && *r == SkipReason::Symlink)
        );
        assert_eq!(scan.skipped.len(), 3, "{:?}", scan.skipped);
    }

    #[test]
    fn skipped_items_carry_their_path_and_inode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/notes:v2.txt"), b"renamed").unwrap();
        symlink("notes:v2.txt", root.join("docs/link")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
        // Some file systems (APFS) refuse a name that is not UTF-8 at all.
        use std::os::unix::ffi::OsStrExt;
        let not_unicode = std::ffi::OsStr::from_bytes(b"bad\xff");
        let has_not_unicode = std::fs::write(root.join(not_unicode), b"x").is_ok();

        let scan = scan(root).unwrap();
        let inode = |path: &str| std::fs::symlink_metadata(root.join(path)).unwrap().ino();
        let find = |path: &str| {
            scan.skipped
                .iter()
                .find(|s| s.path == path)
                .unwrap_or_else(|| panic!("{path} not skipped: {:?}", scan.skipped))
        };
        for path in ["docs/notes:v2.txt", "docs/link", "socket"] {
            let skipped = find(path);
            let components: Vec<String> = path.split('/').map(str::to_owned).collect();
            assert_eq!(skipped.components, Some(components), "{path}");
            assert_eq!(
                skipped.fingerprint.map(|f| f.inode),
                Some(inode(path)),
                "{path}"
            );
        }
        assert_eq!(find("socket").reason, SkipReason::Special);
        if has_not_unicode {
            let skipped = find("bad\u{fffd}");
            assert_eq!((&skipped.components, skipped.fingerprint), (&None, None));
        }
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_skipped_and_the_rest_scanned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("folder");
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(root.join("private/secret.txt"), b"secret").unwrap();
        std::fs::write(root.join("notes.txt"), b"notes").unwrap();
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(&root.join("private"), 0o000);
        if std::fs::read_dir(root.join("private")).is_ok() {
            mode(&root.join("private"), 0o755);
            eprintln!("skipped: running as root, which lists any folder");
            return;
        }

        let found = scan(&root);
        mode(&root, 0o000);
        let refused = scan(&root);
        mode(&root, 0o755);
        mode(&root.join("private"), 0o755);

        let found = found.unwrap();
        assert_eq!(names(&found), vec!["notes.txt"]);
        assert_eq!(found.skipped.len(), 1, "{:?}", found.skipped);
        let private = &found.skipped[0];
        assert_eq!(private.path, "private");
        assert!(
            matches!(&private.reason, SkipReason::Unreadable(e) if e.contains("ermission denied")),
            "{private:?}"
        );
        assert!(private.fingerprint.is_some());
        let refused = refused.unwrap_err();
        assert!(refused.to_string().contains("cannot read"), "{refused}");
    }

    #[test]
    fn content_is_chunked_and_busy_files_detected() {
        let dir = tempfile::tempdir().unwrap();
        let keys = test_keys();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, vec![7u8; 3 * 1024 * 1024]).unwrap();
        let (content, fp) = read_content(&path, &keys).unwrap().unwrap();
        assert_eq!(content.size, 3 * 1024 * 1024);
        assert_eq!(fp.size, content.size);
        assert!(!content.chunks.is_empty());
        let again = read_content(&path, &keys).unwrap().unwrap().0;
        assert_eq!(again, content, "deterministic");

        let fp = |size, mtime_ns| Fingerprint {
            size,
            mtime_ns,
            inode: 1,
        };
        assert!(stable(fp(10, 5), fp(10, 5), 10));
        assert!(!stable(fp(10, 5), fp(12, 6), 12), "grew while read");
        assert!(!stable(fp(10, 5), fp(10, 6), 10), "rewritten while read");
        assert!(!stable(fp(10, 5), fp(10, 5), 8), "short read");

        let empty = dir.path().join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert!(
            read_content(&empty, &keys)
                .unwrap()
                .unwrap()
                .0
                .chunks
                .is_empty()
        );
    }
}
