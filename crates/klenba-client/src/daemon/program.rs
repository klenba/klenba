//! Whether an update replaced the program the daemon runs. Package managers
//! install a new file and rename it over the old path, so the path then names a file
//! other than the one running. A new file is run once with `--version`: only one that
//! answers with another klenba version is worth switching to.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// How long `--version` gets to answer.
const TIMEOUT: Duration = Duration::from_secs(5);

/// What the last look at the path found, to tell a new file from the same one. A file
/// written in place keeps its inode, so its size and modification time count too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct File {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
}

impl File {
    fn at(path: &Path) -> Option<File> {
        let m = std::fs::metadata(path).ok()?;
        Some(File {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: (m.mtime(), m.mtime_nsec()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The same file, the same version installed again, or nothing there at the moment.
    Unchanged,
    /// Another version: the first line of its `--version`.
    Updated(String),
    /// A new file that does not answer `--version` as klenba does, and why.
    DoesNotRun(String),
}

#[derive(Debug)]
pub struct Program {
    path: PathBuf,
    seen: Option<File>,
    /// What this klenba's `--version` says.
    ours: String,
    timeout: Duration,
}

impl Program {
    /// The program at `path`, as it is now: the one this daemon was started from.
    pub fn new(path: PathBuf) -> Program {
        Program::with(path, format!("klenba {}", crate::VERSION), TIMEOUT)
    }

    fn with(path: PathBuf, ours: String, timeout: Duration) -> Program {
        let seen = File::at(&path);
        Program {
            path,
            seen,
            ours,
            timeout,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Looks at the path again. A new file is run at most once, whatever it answers.
    pub async fn check(&mut self) -> Checked {
        let Some(file) = File::at(&self.path) else {
            return Checked::Unchanged;
        };
        if self.seen == Some(file) {
            return Checked::Unchanged;
        }
        self.seen = Some(file);
        match self.version().await {
            Ok(line) if line == self.ours => Checked::Unchanged,
            Ok(line) if line.starts_with("klenba ") => Checked::Updated(line),
            Ok(line) => {
                Checked::DoesNotRun(format!("its --version said `{line}`, not a klenba version"))
            }
            Err(reason) => Checked::DoesNotRun(reason),
        }
    }

    /// The first line the program prints for `--version`.
    async fn version(&self) -> Result<String, String> {
        let mut attempt = 0;
        let child = loop {
            let spawned = tokio::process::Command::new(&self.path)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn();
            match spawned {
                // "Text file busy": still open for writing somewhere, for a moment.
                Err(e) if e.raw_os_error() == Some(26) && attempt < 5 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(format!("cannot run it: {e}")),
                Ok(child) => break child,
            }
        };
        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                format!(
                    "it did not answer --version within {} s",
                    self.timeout.as_secs_f32()
                )
            })?
            .map_err(|e| format!("cannot run it: {e}"))?;
        if !output.status.success() {
            return Err(format!("its --version exited with {}", output.status));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned())
    }
}

#[cfg(test)]
mod tests;
