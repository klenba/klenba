# Proposal

## Why

The server is to run on Cloudflare: a Worker in front, a Durable Object per namespace and one for the accounts. A test on the `spike/workers` branch (`spike/klenba-worker/FINDINGS.md`) ran klenba's namespace rules, unchanged, on a Durable Object's SQLite under `wrangler dev`. Each kind of conflict, the change feed, rollback and racing commits all behaved as on the server.

Getting there took nine cuts, and none of them was in the rules themselves. Today the rules share a crate with SQLite (`sqlx`), the bucket client (`reqwest`), the HTTP layer (`axum`) and tokio's timers, none of which can build for WebAssembly. Moving the rules into a crate of their own, kept buildable for wasm by CI, is the step every version of the Worker needs. After it, building the Worker is mostly a matter of adding a backend.

## What Changes

- **A new crate, `klenba-rules`,** holding what both the server and the Worker run, with no I/O of its own:
  - the storage traits, their row types and `StoreError`;
  - blob names and the `BlobStore` trait;
  - `ApiError`, with axum's response conversion behind an `axum` feature;
  - the `Notifier` trait and the in-process notifier;
  - the namespace service, without `wait`;
  - the accounts service and the login throttle.
- **The conformance suites move with them,** behind a `conformance` feature, so that any backend can run them, the Durable Object's included. Their blob store becomes an in-memory one.
- **The server keeps** everything that needs the machine:
  - SQLite, the disk and S3 blob stores;
  - the HTTP layer and the composition across services (upload, download, housekeeping, waiting across namespaces);
  - waiting for one namespace, which needs tokio's timer;
  - backups, settings, the data directory, the admin commands and the test server.

  It re-exports the moved modules under their current paths, so the rest of the server and every test keep their imports.
- **CI builds `klenba-rules` for `wasm32-unknown-unknown`,** so it stays buildable for a Worker.
- **Nothing changes for clients or the owner:** the same behaviour, protocol, database and image. Every existing test still passes.
- Not in this change: the Worker, Durable Objects, R2's Workers binding, and any change to the rules.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. This is a restructuring with no change in behaviour, so the change sets `skip_specs`. The existing specs, all unchanged, remain what the tests check.

## Impact

- `crates/klenba-rules` (new): `store`, `blob`, `error`, `notify`, `namespace`, `accounts`, `throttle` and `conformance`, taken from `crates/klenba-server/src` with only the edits in the design.
- `crates/klenba-server`:
  - it depends on `klenba-rules` (with `axum`, and `conformance` for tests), and its `store`, `blob`, `error`, `notify`, `namespace`, `accounts` and `throttle` modules re-export it alongside its own backends;
  - `sync.rs` gains the per-namespace `wait`.
- The workspace's `Cargo.toml` lists the new crate. `Cargo.lock` gains it, but no new third-party crates: the new crate's dependencies are a subset of the server's.
- `.forgejo/workflows/ci.yml`: a step that adds the `wasm32-unknown-unknown` target and checks the new crate for it.
- No change to the Dockerfile (it already copies the whole workspace), the protocol, the client or the docs for operators.
