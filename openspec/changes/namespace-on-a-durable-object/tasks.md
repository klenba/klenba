# Tasks

## 1. Groundwork in klenba-rules

- [x] 1.1 Make the conformance feature build for wasm (design D5):
  - tokio's `rt` and `time` only;
  - `conformance::now()` reading `SystemTime` natively and `Date.now()` on wasm, through `js-sys` as a wasm-only dependency;
  - `MemoryBlobs` and `sweeping_leftovers` use it.

  Verify `cargo check -p klenba-rules --features conformance --target wasm32-unknown-unknown` succeeds, and the SQLite suites still pass (9 accounts cases, 19 namespace cases).
- [x] 1.2 Add the per-transaction and per-call paragraph to the store contract (D3). Verify `cargo doc -p klenba-rules --no-deps` builds without warnings.

## 2. The Worker and the namespace object

- [x] 2.1 Create `crates/klenba-worker` (D1):
  - `cdylib` and `rlib`, on `worker` 0.8.7 and `klenba-rules`, with a `conformance` feature;
  - `wrangler.toml` with the `NAMESPACE` SQLite class;
  - crate docs saying what it is and that it is not yet deployable.

  Verify that natively the workspace builds and clippy passes, `cargo check -p klenba-worker --target wasm32-unknown-unknown` succeeds, and `worker-build --release` produces the Worker.
- [x] 2.2 Add the object's storage (D2) and the per-call transaction (D3): the schema, `DoStore` and `DoTx` for every `NamespaceTx` method, the abandoned-transaction mark, and the polled-once check. Verify the code builds for wasm and natively, with no warnings. Its behaviour is verified in group 3.
- [x] 2.3 Add the Worker's routing and the object's calls (D4): commit, changes, revisions, missing, chunk name, record, usage, seq, cleanup and sweep, with `MemoryBlobs` and `LocalNotifier`, and errors as `ErrorBody` JSON. Verify through group 3's tests.

## 3. Testing in workerd

- [x] 3.1 Add the harness (D7): `tests/workerd.rs` with a fixture that starts `wrangler dev` once on a free port with the `conformance` feature, and stops it and its children afterwards. All tests are `#[ignore]`. Verify:
  - a smoke test (a new namespace has sequence value 0 and an empty feed) passes with `--ignored`;
  - a plain `cargo test --workspace` skips the tests.
- [x] 3.2 Add the conformance route (D5) and a test running each of the 13 sequential cases inside workerd, plus a test-only case that always fails, to show the harness reports failure. Verify all 13 pass, and the failing case is reported as a failure with its message.
- [x] 3.3 Add the call-level tests for the other 6 guarantees (D6), with the two rollback routes under the `conformance` feature. Verify each passes:
  - serialized sequence values;
  - one winner for racing creates and edits;
  - cleanup racing a commit;
  - rollback of a failed and of an abandoned call;
  - no half-commits seen;
  - separate namespaces.

## 4. CI

- [x] 4.1 Add the `worker` job (D8): the wasm target, `worker-build` 0.8.7 (cached), the wasm check, and the ignored tests under `wrangler dev`. Make `cargo-deny` pass with the new dependencies, adding a license to `deny.toml` only after reading it. Verify the job runs on CI and passes, and `check` passes `cargo-deny`.

  Done: on run 656 (`3a60130`), `worker` passed all 9 tests in workerd in 16 minutes, and saved its cache. `check` passed `cargo-deny` (advisories, bans, licenses and sources), with no change to `deny.toml`. Two earlier runs failed: the first, on the runner's 20-minute limit (hence `needs: check`); the second, on a request `wrangler dev`'s proxy dropped (D7).

## 5. End to end

- [x] 5.1 Verify all four CI jobs pass on the last pushed commit, and record the Worker's compressed wasm size here.

  Done: `check`, `worker`, `image` and `test-macos` all passed on run 656 (`3a60130`). The Worker from `worker-build --release` is 874 KB of wasm, 256 KB gzipped (the spike's was 228 KB), against Workers' 3 MB compressed limit on the free plan.
