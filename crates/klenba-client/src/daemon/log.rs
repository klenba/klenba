//! The daemon's log: a line for each cycle that changed something, each conflicted copy,
//! each item newly skipped, and each change of state. Standard error by default (the
//! journal on Linux adds the time); a file kept below a size limit when asked for (the
//! launch agent on macOS).

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::time::format_time_seconds;

#[derive(Debug, Clone)]
pub enum Log {
    Stderr,
    /// A file, renamed to `<name>.1` (replacing the previous one) once it reaches
    /// `max_bytes`.
    File {
        path: PathBuf,
        max_bytes: u64,
    },
    /// Kept in memory, for tests.
    Memory(Arc<Mutex<Vec<String>>>),
}

impl Log {
    pub fn file(path: PathBuf) -> Log {
        Log::File {
            path,
            max_bytes: 1 << 20,
        }
    }

    pub fn memory() -> (Log, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        (Log::Memory(lines.clone()), lines)
    }

    pub fn line(&self, text: &str) {
        match self {
            Log::Stderr => eprintln!("{text}"),
            Log::Memory(lines) => lines.lock().expect("not poisoned").push(text.to_owned()),
            Log::File { path, max_bytes } => {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if std::fs::metadata(path).is_ok_and(|m| m.len() >= *max_bytes) {
                    let mut old = path.clone().into_os_string();
                    old.push(".1");
                    let _ = std::fs::rename(path, old);
                }
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{} {text}", format_time_seconds(now));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_file_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/daemon.log");
        let log = Log::File {
            path: path.clone(),
            max_bytes: 1000,
        };
        for i in 0..200 {
            log.line(&format!("line {i}: something happened"));
        }
        let current = std::fs::metadata(&path).unwrap().len();
        let previous = std::fs::metadata(dir.path().join("logs/daemon.log.1"))
            .unwrap()
            .len();
        assert!(current < 1100 && previous < 1100, "{current} {previous}");
        assert!(std::fs::read_to_string(&path).unwrap().contains("line 199"));
        assert_eq!(
            std::fs::read_dir(dir.path().join("logs")).unwrap().count(),
            2,
            "one previous file kept"
        );
    }
}
