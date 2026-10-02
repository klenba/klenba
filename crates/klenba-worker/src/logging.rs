//! The rules log through `tracing`, as the home server does; here each line goes to the
//! Worker's console, which `wrangler tail` and Miniflare show. Errors and warnings go to
//! the console's error and warning streams, the rest to its log.

use std::io;

use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;
use worker::{console_error, console_log, console_warn};

/// Starts forwarding, once per isolate: later calls change nothing.
pub fn init() {
    let _ = tracing_subscriber::fmt()
        .with_writer(Console)
        .without_time()
        .with_target(false)
        .with_max_level(Level::INFO)
        .try_init();
}

/// Makes a writer for each line, knowing its level.
struct Console;

/// One line, written to the console when it is complete.
struct Line {
    level: Level,
    text: Vec<u8>,
}

impl<'a> MakeWriter<'a> for Console {
    type Writer = Line;

    fn make_writer(&'a self) -> Line {
        Line {
            level: Level::INFO,
            text: Vec::new(),
        }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Line {
        Line {
            level: *meta.level(),
            text: Vec::new(),
        }
    }
}

impl io::Write for Line {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.text);
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        match self.level {
            Level::ERROR => console_error!("{text}"),
            Level::WARN => console_warn!("{text}"),
            _ => console_log!("{text}"),
        }
    }
}
