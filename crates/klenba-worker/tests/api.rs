//! The shared API suite (`klenba-api-conformance`) against the Worker under Miniflare:
//! the same cases the home server passes.
//!
//! Each case is its own test instance (`/__test/<instance>`), with its own Accounts
//! object and clock, and goes through the real admin routes with the test environment's
//! admin token. Ignored unless asked for, as the other Worker tests are.

mod common;

use common::OnWorker;

klenba_api_conformance::api_conformance!(
    OnWorker::new(),
    #[ignore = "needs Node.js and worker-build: run with --ignored"]
);
