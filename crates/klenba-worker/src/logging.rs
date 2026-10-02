//! The rules log through `tracing`, as the home server does; here each line goes to the
//! Worker's console, which `wrangler tail` and Miniflare show. Errors and warnings go to
//! the console's error and warning streams, the rest to its log. Cloudflare keeps the
//! console's lines (`[observability]` in `wrangler.toml`), and each request to the API
//! adds one of its own ([`request`]).

use std::io;

use serde::Serialize;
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

/// Logs a request to the API: its route's name (`front::Route::name`), its method, the
/// status it answered and how long that took. Never its path, which can carry an invite
/// code, a username or an ID.
pub fn request(route: &'static str, method: &str, status: u16, ms: u64) {
    console_log!("{}", request_line(route, method, status, ms));
}

/// The request's line, as a JSON object, which Cloudflare's dashboard reads as fields.
pub fn request_line(route: &'static str, method: &str, status: u16, ms: u64) -> String {
    #[derive(Serialize)]
    struct Line<'a> {
        route: &'static str,
        method: &'a str,
        status: u16,
        ms: u64,
    }
    let line = Line {
        route,
        method,
        status,
        ms,
    };
    serde_json::to_string(&line).unwrap_or_default()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_line_is_a_json_object_of_four_fields() {
        let line: serde_json::Value =
            serde_json::from_str(&request_line("commit", "POST", 200, 34)).unwrap();
        assert_eq!(
            line,
            serde_json::json!({"route": "commit", "method": "POST", "status": 200, "ms": 34})
        );
    }
}
