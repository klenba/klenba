# Tasks

## 1. The new crate

- [x] 1.1 Count the tests the workspace runs now (per binary), to compare at the end. Verify the counts are recorded here.
  - Before, on `913ce97`: 454 tests, none failing.
    - klenba-server: lib 110 (of them, 6 accounts and 20 namespace conformance cases), accounts 16, admin 4, backup 2, end_to_end 1, runtime 3, server_doc 3, sync 14.
    - klenba-client: lib 124, main 1, and 70 across its 15 test binaries.
    - klenba-core: lib 80, dependency_policy 2, end_to_end 1, format_doc 7.
    - klenba-protocol: protocol_doc 3, samples 7.
- [x] 1.2 Create `crates/klenba-rules` (design D1, D4, D5):
  - add it to the workspace dependencies;
  - give it the subset of the server's dependencies the moved code uses: `axum` optional behind an `axum` feature, tokio with `sync` only, and `getrandom`'s `wasm_js` for wasm32;
  - give it crate docs saying what belongs in it, that nothing in it does I/O, and that it must build for wasm.

  Verify `cargo build -p klenba-rules` succeeds on an empty crate with those features.
- [x] 1.3 Move `store/mod.rs` (traits, rows, `StoreError` with D3's conversion), `blob`'s names and trait, `error.rs`, `notify.rs`, `throttle.rs`, `accounts.rs` and `namespace/` into it, with `wait` replaced by `subscribe()` (D2). In the server:
  - depend on it with the `axum` feature;
  - re-export the moved modules at their old paths, with `store` and `blob` re-exporting next to the server's own backends;
  - move `wait` into `sync.rs`.

  Verify the workspace builds with no warnings, and that the server's other modules and all tests compile with their imports unchanged.
- [x] 1.4 Verify the whole workspace's tests pass, with the same counts as 1.1 per binary (allowing only for the conformance cases moving binaries in group 2).
  - After the move: 454 tests, none failing. The server's library went from 110 to 103, and `klenba-rules` has 7: the notify, throttle and pure accounts tests that moved with their modules. The three accounts tests that needed SQLite became accounts conformance cases (6 to 9) in the server's library. Every other binary is unchanged.

## 2. The conformance suites for any backend

- [x] 2.1 Move the accounts and namespace suites into `klenba_rules::conformance` behind the `conformance` feature (D6), with:
  - an in-memory blob store in place of the disk one;
  - exported macros taking a backend constructor;
  - `waiting_for_changes` moved to the server's tests against `sync::wait`.

  The server runs both suites for SQLite through the macros, and its other tests use `user_with_namespace` from the feature. Verify the same cases run and pass as before: 6 accounts, 20 namespace (19 in the suite, 1 in the server).
  - The suites run from `klenba_rules` against SQLite: 9 accounts cases (the 6, plus the 3 SQLite-backed accounts tests made cases in 1.3) and 19 namespace cases. `waiting_for_a_commit` is in the server's `sync.rs`. Still 454 tests in the workspace, all passing.

## 3. Building for wasm

- [x] 3.1 Verify `cargo check -p klenba-rules --target wasm32-unknown-unknown` succeeds locally with the default features. Add the step to CI's `check` job (D5), and verify it runs there and passes.
  - Locally, it succeeds with the default features. The `axum` feature does not build for wasm (axum needs tokio's networking), as expected: it is the server's, and `Cargo.toml` says so.
  - CI's new step ("Build the rules for WebAssembly") ran on `305bf67`: it checked `klenba-rules` for `wasm32-unknown-unknown` after building `wasm-bindgen`, in 2 m 28 s, and passed.

## 4. End to end

- [x] 4.1 Verify the whole workspace passes on all three CI jobs, checked on the last pushed commit. The `image` job confirms the Dockerfile builds unchanged.
  - `4245936`, the move, failed `check` on a test from the backup change: `a_server_rebuilt_from_its_bucket` assumed a 3 MB file always has several chunks, but where they are cut depends on the random chunking key. `305bf67` makes its files bigger than `MAX_CHUNK`; it passed five runs locally.
  - CI then passed all three jobs on `305bf67`, the image build included.
