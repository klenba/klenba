# Design

## Context

- **What the test on `spike/workers` cut** (`spike/klenba-worker/CUTS.txt`), to make the rules build for wasm32:
  - the SQLite backend and its re-exports in `store/mod.rs`;
  - the disk and S3 stores and the `Blobs` enum in `blob/mod.rs`;
  - axum's `IntoResponse` for `ApiError`;
  - `Namespace::wait`, which uses `tokio::time::timeout`;
  - the conformance suites.

  `klenba-core` and `klenba-protocol` needed only `getrandom`'s `wasm_js` feature.
- **The accounts service** (`accounts.rs`) needs `base64`, `hmac`, `sha2`, `subtle`, `klenba-core` and randomness. The login throttle (`throttle.rs`) is plain data behind a `Mutex`, handed the time. Both build for wasm.
- **`StoreError`'s automatic conversions:** `sqlite.rs` turns `sqlx` and migration errors into `StoreError` through `From` impls defined there. It relies on that conversion with `?` about 170 times.
- **The conformance suites** (`store/conformance/`) are generic over the traits, but they:
  - hand-place blob bytes in a `DiskBlobStore` in a temporary directory;
  - test `wait` among the namespace cases;
  - are run by a macro that builds a SQLite store.
- **The workspace** takes every directory under `crates/` as a member. The Dockerfile copies the whole repository and builds `-p klenba-server`. CI's `check` job runs format, clippy, tests and `cargo-deny` on `rust:1.98.1`.

## Goals / Non-Goals

**Goals:**

- One crate holding everything a Worker would run, kept buildable for `wasm32-unknown-unknown` by CI.
- No change to behaviour, to any test's expectations, or to the server's imports.
- The conformance suites runnable against any backend.

**Non-Goals:**

- The Worker, Durable Object backends, and R2 through the Workers binding.
- Running the conformance suites inside workerd.
- Changing any rule, API or type beyond what the move needs.

## Decisions

### D1. `klenba-rules`: what goes in, what stays

```text
klenba-rules  (no I/O; builds for wasm32)      klenba-server  (the machine)
  store     traits, rows, StoreError             store::sqlite (sqlx)
  blob      BlobName, StoredBlob, BlobStore      blob::{disk, s3, Blobs}
  error     ApiError [+ axum feature]            http/ (axum), AppState
  notify    Notifier, LocalNotifier              sync::wait, per namespace and across
  namespace the service, minus wait              chunks.rs (upload, download, housekeeping)
  accounts  the service                          backup/, config, datadir, admin,
  throttle  login throttling                     move_chunks, main, testing
  conformance [feature]
```

- **The name** fits beside `klenba-protocol` ("no I/O"): these are the server's rules, without the server.
- **The server re-exports the moved modules where they were.** `pub use klenba_rules::{accounts, error, namespace, notify, throttle};`, and its own `store` and `blob` modules re-export the rules' items next to the SQLite, disk and S3 code. Every `crate::…` path in the server and every `klenba_server::…` path in the tests then stays valid.
- **Alternative: features on the server crate** to leave out `sqlx`, `axum` and the rest when building for wasm. Rejected: it couples the Worker's build to every server dependency, and nothing would stop a rule from reaching for one of them.

### D2. `wait` leaves the namespace service

`Namespace::wait` needs a timer, and tokio's timer only runs inside a tokio runtime. A Durable Object would wait with the Worker's own timer.

- **The service gains `subscribe()`,** which returns its notifier's receiver for the namespace.
- **`wait` becomes a function in the server's `sync.rs`:** subscribe, read `seq()`, then wait on the receiver within tokio's timeout. This is the same order as today, so a commit between subscribing and reading is still not missed.
- **Its conformance case moves to the server's tests,** with the server function under test.

### D3. `StoreError` takes any error, as `anyhow::Error` does

After the move, `StoreError` is foreign to the server, and so are `sqlx`'s error types. The orphan rule then forbids `impl From<sqlx::Error> for StoreError` in the server.

- **`StoreError` gains a blanket `From<E: std::error::Error + Send + Sync + 'static>`** and stops implementing `std::error::Error` itself. The second part is what makes the blanket impl coherent, the same way `anyhow::Error` works. Every `?` in `sqlite.rs`, and anywhere else, then keeps working unchanged.
- **The places that relied on it being an `Error`** use it through `Display` or their own `From<StoreError>` (`ApiError`, `BackupError`, `MoveError`, `DataDirError`). The compiler finds any other.
- **Fallback, if dropping `std::error::Error` breaks more than a few places:** an extension method on `sqlx` results in `sqlite.rs` (`.db()?`), applied mechanically.
- **Alternative: a `sqlx` feature on `klenba-rules`.** Rejected: the rules crate would name the server's database library.

### D4. `ApiError` and axum

- **The response conversion moves behind an `axum` feature** of `klenba-rules`, with `axum` an optional dependency, and the server turns it on. One error type stays, with no conversion layer, and the HTTP handlers are untouched.
- **A Worker built without the feature** turns `ApiError` into its own responses. workers-rs can also host axum, and could then turn the feature on.

### D5. Building for wasm

- **`klenba-rules`'s `Cargo.toml` turns on `getrandom`'s `wasm_js` feature for `cfg(target_arch = "wasm32")` only,** so the crate builds for wasm with no flags, and native builds are unchanged.
- **Its tokio dependency is `default-features = false, features = ["sync"]`.** The `conformance` feature adds what tests need (`rt`, `macros`, `time`), and is only turned on natively.
- **CI's `check` job** adds the target with `rustup target add wasm32-unknown-unknown` and runs `cargo check -p klenba-rules --target wasm32-unknown-unknown`. It runs after the tests, with the same cache. A dependency that does not build for wasm then fails CI the day it is added.

### D6. The conformance suites for any backend

- **They move to `klenba_rules::conformance`,** behind the `conformance` feature: `user_with_namespace`, the `FreshNamespace` hook and every case.
- **A `MemoryBlobs` store** in that module replaces the `DiskBlobStore` the namespace cases put bytes into. Those cases only need bytes to be stored, fetched, listed and removed, which is the same contract the blob conformance suite pins down.
- **Exported macros** (`accounts_conformance!` and `namespace_conformance!`) take an expression that builds a fresh backend, and expand to one `#[tokio::test]` per case. The server invokes them for SQLite, and keeps `impl FreshNamespace for SqliteStore` (its own type, so the orphan rule allows it).
- **The server's other tests** that used `crate::store::conformance::user_with_namespace` use the moved function through the feature, which the server's dev-dependency on `klenba-rules` turns on.

## Risks / Trade-offs

- **[A move this size can change behaviour by accident]** → The rules move as files, with only the edits above. The re-exports keep every import, so most of the server is untouched. The whole test suite is the check, and it must pass with the same tests (the conformance cases counted before and after).
- **[`StoreError` no longer implementing `std::error::Error`]** could surprise code that boxes it → The compiler finds every such place, and D3 has a fallback.
- **[A wasm build only in CI]** → The check runs on every push. The crate's docs say it must build for wasm, and why.
- **[Compile time]** → One more crate in the workspace. The build graph splits, which, if anything, helps incremental builds.

## Migration Plan

Nothing to migrate: no schema, protocol or behaviour change. The next image the owner's server is rebuilt with includes it.
