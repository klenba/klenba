//! The build script of the binaries that say which commit they are: `klenba` and the
//! Worker. Sets `KLENBA_COMMIT` to the git commit being built, abbreviated, with `-dirty`
//! when tracked files differ from it, or `unknown` without git.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn main() {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo");
    let root = PathBuf::from(manifest_dir).join("../..");
    rerun_on_changes(&root);
    let commit = match text(&root, &["rev-parse", "--short", "HEAD"]) {
        Some(commit) => match git(&root, &["diff", "--quiet", "HEAD", "--"]) {
            Some(out) if out.status.success() => commit,
            Some(out) if out.status.code() == Some(1) => format!("{commit}-dirty"),
            _ => "unknown".to_owned(),
        },
        None => "unknown".to_owned(),
    };
    println!("cargo:rustc-env=KLENBA_COMMIT={commit}");
}

/// Reruns when the answer could change: a commit, checkout or `git add` (`HEAD`, the
/// index, the refs), or an edit to any tracked file. Paths that don't exist are left
/// out, as Cargo would rerun for them every time.
fn rerun_on_changes(root: &Path) {
    let mut paths = Vec::new();
    if let Some(dir) = text(root, &["rev-parse", "--path-format=absolute", "--git-dir"]) {
        let dir = PathBuf::from(dir);
        paths.extend([dir.join("HEAD"), dir.join("index")]);
    }
    if let Some(dir) = text(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) {
        let dir = PathBuf::from(dir);
        paths.extend([dir.join("refs"), dir.join("packed-refs")]);
    }
    if let Some(files) = text(root, &["ls-files", "-z"]) {
        paths.extend(
            files
                .split('\0')
                .filter(|f| !f.is_empty())
                .map(|f| root.join(f)),
        );
    }
    for path in paths.iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn git(root: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
}

/// A git command's output, trimmed, when it succeeds.
fn text(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args).filter(|out| out.status.success())?;
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}
