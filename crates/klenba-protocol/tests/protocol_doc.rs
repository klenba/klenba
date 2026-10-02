//! Keeps `docs/protocol.md` and the protocol crate in agreement.

use klenba_protocol::limits::*;
use klenba_protocol::{ConflictCode, ErrorCode};

const DOC: &str = include_str!("../../../docs/protocol.md");

#[test]
fn every_error_code_is_documented_with_its_status() {
    for code in ErrorCode::ALL {
        let row = format!("| {} | `{}` |", code.http_status(), code.as_str());
        assert!(DOC.contains(&row), "docs/protocol.md lacks the row {row:?}");
    }
}

#[test]
fn every_conflict_code_is_documented() {
    for code in ConflictCode::ALL {
        let row = format!("| `{}` |", code.as_str());
        assert!(
            DOC.contains(&row),
            "docs/protocol.md lacks the conflict code {row:?}"
        );
    }
}

#[test]
fn limits_are_documented() {
    assert_eq!(MAX_CHUNK_BODY, 8 * 1024 * 1024 + 58);
    assert_eq!(MAX_JSON_BODY, 16 * 1024 * 1024);
    for (limit, text) in [
        (
            MAX_ENCRYPTED_METADATA == 4096,
            "| Encrypted metadata per operation | 4 KiB |",
        ),
        (
            MAX_OPS_PER_COMMIT == 1000,
            "| Operations per commit | 1000 |",
        ),
        (
            MAX_CHUNKS_PER_OP == 100_000,
            "| Chunks per operation | 100000 |",
        ),
        (
            MAX_MISSING_IDS == 10_000,
            "| IDs per missing-chunk check | 10000 |",
        ),
        (
            MAX_CHANGES_PAGE == 1000,
            "| Entries per changes page | 1000 |",
        ),
        (
            WAIT_DEFAULT_SECS == 50 && WAIT_MAX_SECS == 90,
            "| Long-poll timeout | 50 s default, 90 s maximum |",
        ),
        (true, "| Chunk body | 8 MiB + 58 bytes"),
        (true, "| JSON body | 16 MiB |"),
    ] {
        assert!(limit, "constant changed without updating the test: {text}");
        assert!(DOC.contains(text), "docs/protocol.md lacks {text:?}");
    }
}
