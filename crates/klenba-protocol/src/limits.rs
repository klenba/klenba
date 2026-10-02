//! Limits both sides enforce.

use klenba_core::chunking::MAX_CHUNK;
use klenba_core::envelope::OVERHEAD;

/// The largest chunk upload: a maximum-size chunk in its envelope.
pub const MAX_CHUNK_BODY: usize = MAX_CHUNK + OVERHEAD;
/// The largest JSON request body.
pub const MAX_JSON_BODY: usize = 16 * 1024 * 1024;
/// The largest encrypted metadata in a commit operation.
pub const MAX_ENCRYPTED_METADATA: usize = 4 * 1024;
/// Operations per commit.
pub const MAX_OPS_PER_COMMIT: usize = 1000;
/// Chunks one file revision may list: a file of 48 GiB at the smallest chunk size, about
/// 200 GiB at the average.
pub const MAX_CHUNKS_PER_OP: usize = 100_000;
/// IDs in one missing-chunk check.
pub const MAX_MISSING_IDS: usize = 10_000;
/// Entries per page of the changes feed.
pub const MAX_CHANGES_PAGE: u32 = 1000;
/// Long-poll timeout when the client does not choose one.
pub const WAIT_DEFAULT_SECS: u64 = 50;
/// The longest long-poll timeout.
pub const WAIT_MAX_SECS: u64 = 90;
