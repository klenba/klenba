//! How far a sync has got, for a person watching at a terminal: one line on standard
//! error, rewritten at most twice a second, then left in place when the sync ends.
//! Nothing at all when nobody is watching, as in the daemon or a script.

use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the line is rewritten at most.
const EVERY: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Counts {
    files_read: u64,
    bytes_read: u64,
    chunks_uploaded: u64,
    bytes_uploaded: u64,
    files_downloaded: u64,
    shown_at: Option<Instant>,
}

/// Shared by everything a sync runs, threads included.
pub struct Meter {
    on: bool,
    counts: Mutex<Counts>,
}

impl Meter {
    /// A meter that shows its line when `on`: when a person is at a terminal.
    pub fn new(on: bool) -> Meter {
        Meter {
            on,
            counts: Mutex::default(),
        }
    }

    /// A meter that never shows anything.
    pub fn off() -> Meter {
        Meter::new(false)
    }

    pub fn read(&self, bytes: u64) {
        self.count(|c| {
            c.files_read += 1;
            c.bytes_read += bytes;
        });
    }

    pub fn uploaded(&self, bytes: u64) {
        self.count(|c| {
            c.chunks_uploaded += 1;
            c.bytes_uploaded += bytes;
        });
    }

    pub fn downloaded(&self) {
        self.count(|c| c.files_downloaded += 1);
    }

    /// Shows the final counts, and ends the line, if any was shown.
    pub fn finish(&self) {
        let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if self.on && counts.shown_at.is_some() {
            eprintln!("\r{}\x1b[K", line(&counts));
        }
    }

    fn count(&self, add: impl FnOnce(&mut Counts)) {
        if !self.on {
            return;
        }
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        add(&mut counts);
        if counts.shown_at.is_none_or(|at| at.elapsed() >= EVERY) {
            counts.shown_at = Some(Instant::now());
            eprint!("\r{}\x1b[K", line(&counts));
            let _ = std::io::stderr().flush();
        }
    }
}

/// `Read 12 files (34.5 MB), uploaded 3 chunks (24.0 MB), downloaded 2 files`, leaving
/// out what has not happened.
fn line(c: &Counts) -> String {
    let mut parts = Vec::new();
    if c.files_read > 0 {
        parts.push(format!(
            "read {} ({})",
            plural(c.files_read, "file"),
            size(c.bytes_read)
        ));
    }
    if c.chunks_uploaded > 0 {
        parts.push(format!(
            "uploaded {} ({})",
            plural(c.chunks_uploaded, "chunk"),
            size(c.bytes_uploaded)
        ));
    }
    if c.files_downloaded > 0 {
        parts.push(format!("downloaded {}", plural(c.files_downloaded, "file")));
    }
    let mut text = parts.join(", ");
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

fn plural(n: u64, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_what_happened() {
        let mut c = Counts::default();
        assert_eq!(line(&c), "");
        c.files_read = 12;
        c.bytes_read = 34_500_000;
        assert_eq!(line(&c), "Read 12 files (34.5 MB)");
        c.chunks_uploaded = 1;
        c.bytes_uploaded = 900;
        c.files_downloaded = 2;
        assert_eq!(
            line(&c),
            "Read 12 files (34.5 MB), uploaded 1 chunk (900 bytes), downloaded 2 files"
        );
    }

    #[test]
    fn an_off_meter_counts_nothing_and_shows_nothing() {
        let meter = Meter::off();
        meter.read(10);
        meter.finish();
        assert!(meter.counts.lock().unwrap().shown_at.is_none());
    }
}
