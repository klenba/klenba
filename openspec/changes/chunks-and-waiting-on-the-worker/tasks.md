# Tasks

## 1. The rules

- [x] 1.1 Split `cleanup` and `sweep` (design D2):
  - `forget_stale_chunks(now)` and `unrecorded(blobs, now)` in `klenba-rules`;
  - `cleanup` and `sweep` composed of them and the byte work, in the same order as before;
  - the key `chunks/<namespace>/<file name>` moved into `klenba_rules::blob`, and used by the server's S3 store.

  Verify:
  - the namespace conformance suite passes on SQLite, and its 13 cases inside workerd;
  - the server's chunk, cleanup and sweep tests pass unchanged;
  - `klenba-rules` checks for wasm32.

## 2. The shared suite

- [x] 2.1 Move the server's remaining API tests into `klenba-api-conformance` (D5):
  - `Backend::add_namespace` and `add_mount`;
  - the 12 tests from `sync.rs` and the one from `end_to_end.rs`, with "woken promptly" allowing 15 seconds;
  - the interrupted-upload test reaching the backend through its URL;
  - the home server's wrapper doing the new hooks in its store.

  Verify:
  - `cargo test -p klenba-server` passes the 29 suite cases and every test that stays;
  - the total number of tests is unchanged;
  - clippy passes on the workspace.

## 3. The Worker

- [x] 3.1 Add the Worker's R2 access (D1, D7):
  - the `r2` module (put, get, delete, list by prefix with upload times);
  - the `CHUNKS` binding in both of `wrangler.toml`'s environments;
  - a namespace object whose `Namespace` refuses every use of bytes.

  Verify the crate builds natively and for wasm32 with no warnings, and every existing workerd test still passes.
- [x] 3.2 Add the Accounts call for a namespace owner's quota, and the chunk upload and download routes (D1), with the same statuses as the home server. Verified by 3.5.
- [x] 3.3 Add the namespace object's alarm (D3), its test-only routes (`__alarm`, `__leftover`, `__alarm_time`, `__stored`), and the workerd tests of D6. Verify each passes:
  - an upload arms the alarm about 25 hours ahead;
  - run 2 days later, it removes an uncommitted chunk and a leftover, and keeps a committed chunk;
  - with no recent upload, it does not set itself again.
- [x] 3.4 Add `wait` at the front door (D4): at once if any namespace is past its cursor, then every 10 seconds until the timeout, capped at 90. Verified by 3.5.
- [x] 3.5 Add the test-only route for namespaces and mounts on the instance's Accounts object, and the hooks in the Worker's `Backend`. Verify all 29 suite cases pass against the Worker under `wrangler dev`, three times in a row locally.

## 4. End to end

- [x] 4.1 Push, and verify all four CI jobs pass on the last pushed commit. Check that `worker` runs the 29 cases and stays within the runner's 20 minutes (record its time here), and that `check` and `test-macos` run them against the home server.

  Done: all four jobs passed on run 671 (`cc5ffc9`).
  - `worker` ran the 29 suite cases against the Worker, the failing-case check, and 17 workerd tests, in 5 minutes against the runner's 20.
  - `check` and `test-macos` each ran the 29 cases against the home server, and `check` passed `cargo-deny`.
  - Run 670 before it was cancelled when `cc5ffc9` was pushed. Run 668 failed when GitHub answered the cargo-deny download with a 500, which led to retries for CI's downloads.
