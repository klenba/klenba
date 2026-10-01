# Proposal

## Why

The server is moving to Cloudflare in four changes:
1. the namespace object;
2. accounts and the API's front door;
3. chunks in R2, cleanup alarms and waiting;
4. the move itself.

This is the first. The rules a Worker needs now live in `klenba-rules`, which builds for WebAssembly. The test on `spike/workers` showed them running unchanged on a Durable Object. What's still missing is a backend that is built to last, and a way to know it keeps the rules' contract in the real runtime, not just in a one-off.

That second point carries a finding. On a Durable Object, the unit of atomicity is the call rather than the transaction: the object runs one call at a time, and `storage.transaction()` wraps it. The rules only ever need the call-level guarantee. But six of the namespace suite's 19 cases spell out the per-transaction version, or need threads or two namespaces in one store. They need versions that test the same guarantees the way a Durable Object provides them.

## What Changes

- **A new crate, `crates/klenba-worker`:** a Cloudflare Worker in Rust (workers-rs). It is an ordinary workspace member: it builds and lints natively like every other crate, and is checked for `wasm32-unknown-unknown`.
- **A namespace's storage on its Durable Object's SQLite.** The server's tables, without `namespace_id`, since each object is one namespace. Each coarse call runs inside one `storage.transaction()`, so it is atomic and rolls back if it fails, and so does a call whose transaction wrote and was dropped without committing. A call that ever waited inside its transaction fails loudly rather than letting another request in.
- **The Worker routes each namespace call to that namespace's object:** commit, the changes and revision feeds, missing chunks, a chunk's name, recording a chunk against a quota, usage, the sequence value, cleanup and the sweep. Chunk bytes stay in memory and waiting stays in-process for now.
- **Testing in the real runtime.** Native tests, ignored by default, start `wrangler dev` on the Worker:
  - 13 of the namespace suite's cases run inside workerd, each in a fresh object, through a route that only test builds contain;
  - the other 6 are tested between requests: racing commits and edits, serialized sequence values, cleanup racing a commit, rollback of a failed or abandoned call, no call seeing half of another, and two namespaces kept apart.
- **`klenba-rules`:**
  - its conformance feature builds for wasm, with only tokio's single-threaded runtime and timer;
  - the shared tests read the time from the host, not `SystemTime`;
  - the store contract says atomicity is per transaction on SQLite and per call on a Durable Object, and that the rules need only the latter.
- **CI:** a new `worker` job, beside `check`, installs `worker-build` and runs the Worker's tests under `wrangler dev`, and checks the crate for wasm. The other jobs build it natively as part of the workspace and skip its runtime tests.
- **Not deployable, and not meant to be:** no sign-in, no accounts, no R2, no alarms, no waiting across requests. Those are the next two changes. Nothing changes for the server at home or for clients.

## Capabilities

### New Capabilities

None. Nothing a client or the owner uses changes yet: this Worker is built and tested, never deployed.

### Modified Capabilities

None. The specs describe the server's behaviour wherever it runs, and this change adds no behaviour a client can reach. The change sets `skip_specs`. The specs for running on Cloudflare come with the changes that make it reachable.

## Impact

- New: `crates/klenba-worker` (`Cargo.toml`, `wrangler.toml`, the Worker, the object, its storage, and `tests/workerd.rs`).
- `crates/klenba-rules`:
  - the `conformance` feature's tokio features;
  - a host clock for the shared tests and the in-memory blob store;
  - the store contract's documentation.
- The workspace's `Cargo.toml` and `Cargo.lock`: workers-rs and its dependencies (`wasm-bindgen`, `js-sys` and others) enter the lockfile. `deny.toml` may need a license added, after reading it.
- `.forgejo/workflows/ci.yml`: the `worker` job.
- No change to the server, the client, the protocol or the Dockerfile.
