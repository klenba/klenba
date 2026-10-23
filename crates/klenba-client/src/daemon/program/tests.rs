use std::os::unix::fs::PermissionsExt;

use super::*;

const OURS: &str = "klenba 1.0.0 (aaaaaaa)";
const NEWER: &str = "klenba 1.1.0 (bbbbbbb)";

/// A directory holding `klenba`, a stand-in that counts its runs in `runs`.
struct Bin {
    dir: tempfile::TempDir,
}

impl Bin {
    /// With a stand-in that is never run before the daemon starts.
    fn new() -> Bin {
        let bin = Bin {
            dir: tempfile::tempdir().unwrap(),
        };
        bin.install(&format!("echo '{OURS}'"), 0o755);
        bin
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("klenba")
    }

    /// Installs a new program as a package manager does: written beside it, then
    /// renamed over it.
    fn install(&self, body: &str, mode: u32) {
        let new = self.dir.path().join("klenba.new");
        let runs = self.dir.path().join("runs");
        let script = format!("#!/bin/sh\necho run >> '{}'\n{body}\n", runs.display());
        std::fs::write(&new, script).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::rename(&new, self.path()).unwrap();
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("runs")).map_or(0, |r| r.lines().count())
    }

    /// With the daemon's own timeout. Half a second was too short on CI's Mac, where a
    /// stand-in took longer than that to answer `--version` (run 834).
    fn program(&self) -> Program {
        Program::with(self.path(), OURS.into(), TIMEOUT)
    }
}

#[tokio::test]
async fn an_unchanged_program_is_not_run() {
    let bin = Bin::new();
    let mut program = bin.program();
    assert_eq!(program.check().await, Checked::Unchanged);
    assert_eq!(program.check().await, Checked::Unchanged);
    assert_eq!(bin.runs(), 0);
}

#[tokio::test]
async fn another_version_is_an_update() {
    let bin = Bin::new();
    let mut program = bin.program();
    bin.install(&format!("echo '{NEWER}'"), 0o755);
    assert_eq!(program.check().await, Checked::Updated(NEWER.into()));
    assert_eq!(program.path(), bin.path());
}

#[tokio::test]
async fn the_same_version_again_changes_nothing() {
    let bin = Bin::new();
    let mut program = bin.program();
    bin.install(&format!("echo '{OURS}'"), 0o755);
    assert_eq!(program.check().await, Checked::Unchanged);
    assert_eq!(program.check().await, Checked::Unchanged);
    assert_eq!(bin.runs(), 1, "each new file is run once");
}

#[tokio::test]
async fn a_program_that_does_not_run_is_reported_once() {
    let cases = [
        (format!("echo '{NEWER}'"), 0o644, "cannot run it"),
        ("exit 1".to_owned(), 0o755, "exited"),
        ("exec sleep 30".to_owned(), 0o755, "did not answer"),
        ("echo hello".to_owned(), 0o755, "hello"),
    ];
    for (body, mode, says) in cases {
        let bin = Bin::new();
        let mut program = bin.program();
        bin.install(&body, mode);
        match program.check().await {
            Checked::DoesNotRun(reason) => assert!(reason.contains(says), "{body}: {reason}"),
            other => panic!("{body}: {other:?}"),
        }
        assert_eq!(program.check().await, Checked::Unchanged, "{body}: once");
        // Replaced again, it is looked at again.
        bin.install(&format!("echo '{NEWER}'"), 0o755);
        assert_eq!(
            program.check().await,
            Checked::Updated(NEWER.into()),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_missing_program_is_not_a_change() {
    let bin = Bin::new();
    let mut program = bin.program();
    // Moved aside rather than deleted: a running program keeps its inode in use, so a new
    // file never gets it, as one might after a deletion on some file systems.
    std::fs::rename(bin.path(), bin.dir.path().join("klenba.old")).unwrap();
    assert_eq!(program.check().await, Checked::Unchanged);
    bin.install(&format!("echo '{NEWER}'"), 0o755);
    assert_eq!(program.check().await, Checked::Updated(NEWER.into()));
}
