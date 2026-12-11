# Tasks

## 1. A failing test on klenba-worker

- [ ] 1.1 Add the test route `POST /ns/<id>/__lose_record` to the namespace object, behind the `conformance` feature (D3): it arms the object so that its next `record` commits, then answers 500. Document it beside the other `/ns/<id>/__…` test routes. Verify that `cargo check -p klenba-worker --target wasm32-unknown-unknown` passes with and without `--features conformance`.
- [ ] 1.2 In `tests/workerd.rs`, add a test for the scenario *The answer to recording is lost*: sign up through `OnWorker`, arm the user's namespace, upload a chunk, expect a server error, then expect the chunk not to be reported missing and a download to return the uploaded bytes. Verify that it fails on the current code, at the download, and record how.

## 2. The fix

Blocked by: 1

- [ ] 2.1 In klenba-worker's `upload` (`front.rs`), delete the stored bytes only when the header read-back fails or is not an envelope, or record answers `AlreadyStored` or `OverQuota` (D1). Verify that the test from 1.2 passes, and that `cargo test -p klenba-worker -- --ignored` passes.
- [ ] 2.2 In klenba-server's `upload` (`chunks.rs`), stop deleting the bytes in the `Err` arm (D2). Verify that `cargo test -p klenba-server` passes.

## 3. Checks

Blocked by: 2

- [ ] 3.1 Run all of CI's checks locally (CLAUDE.md, "Commands"), `cargo test -p klenba-worker -- --ignored`, and `openspec validate keep-recorded-chunk-bytes --strict`. Verify that every one passes.
