# Design

## Context

- **`klenba-rules`** holds the storage traits, the namespace service and the conformance suites (feature `conformance`, macros `namespace_conformance!` and `accounts_conformance!`, and `MemoryBlobs`). CI checks it for wasm32 with its default features. Its `conformance` feature asks for tokio's `rt-multi-thread` and `macros`, which do not build for wasm. The cases themselves only use `tokio::spawn`, `yield_now` and `sleep`, so `rt` and `time` would do: the multi-threaded test attribute expands in the server's tests, which have their own full tokio.
- **The namespace suite has 19 public cases.** By what they need:
  - 13 are sequential calls on one namespace: `an_empty_namespace_reads_empty`, `entries_revisions_and_chunks`, `operations_and_revisions`, `revision_conflicts`, `tree_rules`, `chunk_references`, `one_conflict_does_not_sink_the_batch`, `edit_beats_delete`, `changes_feed`, `revision_feed`, `recording_chunks`, `cleanup_of_uncommitted_chunks`, and `sweeping_leftovers`, which reads `SystemTime`, as does `MemoryBlobs`;
  - 3 race threads on one store: `writes_are_serialized`, `racing_commits`, `cleanup_racing_a_commit`;
  - 2 assume per-transaction semantics within one call: `reads_see_one_snapshot` (a read open across a write) and `uncommitted_writes_roll_back` (a write dropped, then a read in the same call);
  - 1 needs two namespaces in one store: `namespaces_are_separate`.
- **The spike** (`spike/workers`, `spike/klenba-worker/FINDINGS.md`) found:
  - workers-rs 0.8.7 has no `transactionSync`, but `storage.transaction()` covers SQL and rolls back when its closure fails;
  - `SqlStorage` and its cursors are `Send + Sync`;
  - raw cursor rows come back as `Vec<SqlStorageValue>`;
  - the rules never waited inside a call;
  - the wasm was 228 KB compressed.
- **A workers-rs crate builds and runs its (empty) tests natively,** checked on this machine, so it can be an ordinary workspace member.
- **CI:** `check` installs Node.js already, for the checkout action. `cargo-deny` checks licenses against an allow-list in `deny.toml`. The macOS job runs `cargo test --workspace`.

## Goals / Non-Goals

**Goals:**

- A namespace backend on a Durable Object that keeps the rules' contract, shown in the real runtime (workerd), not only in the spike.
- A test harness the next three changes reuse, in CI.
- `klenba-rules`' contract stating honestly what each backend guarantees.

**Non-Goals:**

- Sign-in, the accounts object, the client-facing routes, R2, alarms, waiting across requests, deploying.
- Running the accounts suite in workerd: that comes with the accounts object.
- A JavaScript test runner (vitest and the Workers pool): the tests stay in Rust.

## Decisions

### D1. `klenba-worker`: an ordinary workspace member

- **The crate is a `cdylib` (for `worker-build`) and an `rlib` (for its native tests),** on `worker = "0.8.7"` and `klenba-rules`. Its `wrangler.toml` declares the `NAMESPACE` Durable Object class with `new_sqlite_classes`.
- **Natively it builds, lints and runs its tests like any crate.** Its runtime only runs in workerd.
- **A `conformance` feature** (off by default) adds the test-only route (D5) and turns on `klenba-rules/conformance`. Test runs build the Worker with it; nothing else does.
- **Alternative: its own Cargo workspace,** as the spike had. Rejected: a second lockfile, and no clippy or format from the main workspace's steps.

### D2. The namespace's storage on the object's SQLite

- **The spike's `DoStore`, kept:**
  - the server's tables without `namespace_id`, plus a one-row `state` table for `seq` and `usage_bytes`;
  - the same unique index on live name tags, and on revisions' `seq`;
  - rows read through raw cursors.
- **`read_namespace` and `write_namespace` ignore their argument:** the object is the namespace. The Worker routes by namespace (D4), so a call never reaches the wrong object.
- **Transactions are pass-through.** A Durable Object cannot run `BEGIN`; atomicity comes from the call (D3). A transaction that wrote and is dropped without `commit` marks its call as failed.

### D3. A call is the unit of atomicity on a Durable Object

- **Every coarse call runs as `storage.transaction(|_| call)`.** The call fails, and so rolls back, when it returns an error or abandons a transaction that wrote.
- **Inside, the call is polled once (`now_or_never`).** If it ever waits, that is an error ("the rules waited inside a call"). So no other request can be let in mid-call, and no rule change can quietly add a wait. The spike showed the rules never wait.
- **The contract in `klenba-rules`' `store` docs gains one paragraph:**
  - on SQLite, isolation and rollback are per transaction;
  - on a Durable Object, they are per call;
  - each rule runs as one call, and needs only the per-call guarantee;
  - the conformance cases that check the per-transaction form are SQLite's, and a Durable Object's call-level versions check the same guarantees (D6).
- **Alternative: closure-scoped transactions in the traits** (`write_namespace(ns, |tx| ...)`). Rejected for now: it would mean rewriting every rule around async closures, for no difference the rules can see.

### D4. The Worker's routes

`/ns/<namespace id>/<call>`: the Worker parses the ID, takes the object `id_from_name(<id>)`, and forwards the request. The object handles:

```text
POST commit          CommitRequest           -> CommitResponse
GET  changes         ?since=&limit=          -> ChangesResponse
GET  revisions       ?since=&limit=          -> RevisionsResponse
POST missing         MissingChunksRequest    -> MissingChunksResponse
GET  chunk/<id>      -> its blob name, or 404
POST record          {id, size, name, now, quota?} -> {outcome}
GET  usage, seq      -> a number
POST cleanup, sweep  {now} -> how many removed
```

- **Protocol types are used where they exist.** The rest are small serde structs in `klenba-worker`. These are the Worker-to-object calls the front door of change 2 will compose. Here the Worker exposes them directly, which is acceptable only because it is never deployed.
- **Chunk bytes go to an in-memory `MemoryBlobs`, and waiting to a `LocalNotifier`,** both held by the object. They are lost when the object is evicted, which is fine for tests. R2 and Durable Object alarms replace them in change 3.
- **An error becomes a JSON `ErrorBody` with `ApiError`'s status,** mapped by hand, since the `axum` feature does not build for wasm.

### D5. The 13 sequential cases run inside workerd

- **With the `conformance` feature,** `POST /__conformance/namespace/<case>` names a fresh object (a random ID) and runs `klenba_rules::conformance::namespace::<case>` there against its `DoStore`. `FreshNamespace for DoStore` returns the object's own namespace ID, which holds since each case uses one namespace.
- **The cases run directly, without D3's per-call transaction:** they manage their own transactions, as the SQLite suite does.
- **A passing case answers 200. A failing one panics,** and the request fails. A panic hook sends the message to `wrangler dev`'s output, which the native test includes in its failure.
- **The host's clock for the shared tests:** `klenba_rules::conformance::now()` reads `SystemTime` natively and `Date.now()` on wasm (`js-sys`, wasm-only). `MemoryBlobs` and `sweeping_leftovers` use it.
- **The conformance feature builds for wasm** with tokio's `rt` and `time` only. The thread-racing cases still compile there, and are just never run.

### D6. The other 6, between requests

These are native tests over HTTP against the same Worker:

| Guarantee | On SQLite, by | On a Durable Object, by |
|---|---|---|
| Writes serialized | `writes_are_serialized` (threads) | 20 concurrent commits: sequence values 1 to 20, no gaps or repeats |
| One winner | `racing_commits` | 20 racing creates of one name: 1 `ok`, 19 `name_taken`; 10 racing edits of one file: 1 `ok` |
| Cleanup vs commit | `cleanup_racing_a_commit` | Concurrent cleanup and commit of the same chunk: the committed chunk survives |
| Rollback | `uncommitted_writes_roll_back` | A call that writes then fails, and one that abandons a transaction: the sequence value is unchanged |
| Isolation | `reads_see_one_snapshot` | Feed reads during 100-op commits never see part of a commit |
| Separate namespaces | `namespaces_are_separate` | A commit in one namespace leaves another's feed, sequence value and usage at zero |

- **Rollback needs calls the API doesn't have** (a write, then a failure). The test-only feature adds `POST /__conformance/rollback/fail` and `/rollback/abandon`, as in the spike.

### D7. The test harness

- **`crates/klenba-worker/tests/workerd.rs` holds the tests, each `#[ignore = "needs worker-build and wrangler: run with --ignored"]`.**
- **A fixture starts `wrangler dev` once per test binary,** with the `conformance` feature, on a free local port. It waits until the Worker answers, and stops it, and its child processes, when the tests end. It runs `npx wrangler@4` through Node.js, and fails with a clear message when the tools are missing.
- **So a plain `cargo test --workspace` skips them:** on the Mac runner, in `check`, and here without the tools.
- **The deliberately failing case runs alone, in its own test binary (`tests/failing_case.rs`) and so its own Worker.** A panic in a Worker kills the future that would answer, so its request never answers, and it leaves the WebAssembly instance unusable until workerd replaces it. Run beside the other tests, it failed them. Cargo runs test binaries one at a time, and each stops its `wrangler` when it exits.
- **Every request the tests make has a timeout,** and one that never answers counts as a failed case.
- **The `sh` wrapper around wrangler also stops it on TERM, INT or HUP,** not only when its input closes. A timeout around the tests otherwise left wrangler and workerd running.
- **A request that `wrangler dev`'s proxy drops is sent again,** up to three times in all. The proxy sits between the tests and the Worker, and drops a request that arrives just as its idle connection to the Worker closes. Wrangler retries only GET and HEAD, so on CI a racing commit failed with "Network connection lost" before it reached the Worker. Sending again cannot make a test pass wrongly: a request that did run would, run twice, leave an extra sequence value or a conflict.
- **A failed answer shows its text, and wrangler's log,** since errors from the runtime come as plain text, not JSON.

### D8. CI: a `worker` job

- **The job runs after `check` (`needs: check`),** on the same `rust:1.98.1` image, with a pinned Node.js from nodejs.org. It:
  1. adds the `wasm32-unknown-unknown` target;
  2. installs `worker-build` 0.8.7, with the binary kept in the cache;
  3. checks `klenba-worker` for wasm32;
  4. runs `cargo test -p klenba-worker -- --ignored`, which covers both test binaries.
- **It restores its own cache, or else the one `check` just saved,** so the native dependencies come already built.
- **First planned to run beside `check`.** On the first push, both jobs compiled from cold caches on the one Linux runner and passed its 20-minute limit. Neither saved its cache, so every later run would have done the same. Running in sequence avoids that. It adds the `worker` job's time to the run's wall time, but changes nothing in `check`.
- **`cargo-deny`, in `check`, covers the new dependencies.** A license not yet on the allow-list is read before it is added, as `deny.toml` says.

## Risks / Trade-offs

- **[`wrangler dev` in CI is slower, and needs the network]** (npm, and workerd's download) → It is a separate job, wrangler is pinned to a major version, and npm's cache is kept.
- **[workerd's local storage may differ from Cloudflare's]** → The deployed check comes in change 4, which runs the same tests against the real Worker first.
- **[Panics as the failure signal]** → They also reset the object, which is harmless here since every case gets a fresh one. The harness checks that a known-failing case reports failure, so a broken harness cannot pass silently.
- **[Per-call atomicity, if a future rule needs per-transaction semantics within a call]** → The contract states it, D3's polling check catches waits, and the call-level tests would fail on such a rule.
- **[The routes are unauthenticated]** → They are never deployed. Change 2 puts the accounts object and sign-in in front, before change 4 deploys.
- **[A panic in a Worker stalls the requests around it]** (found while building the harness) → Its request never answers, and the instance is unusable until workerd replaces it. The Worker's request paths must not panic. That matters most for change 2's front door, and for `expect`s that could fire on bad input.
- **[Answering without reading a request body disrupts other requests]** (found while building the harness) → workerd raises "Can't read from request stream after response has been sent", resets the Worker, and drops requests in flight with it. Every route here reads its body before answering. Change 2's front door must too, above all when it turns an upload away early (a bad token, over quota): it reads or discards the body first.

- **[`wrangler dev`'s proxy drops a request now and then]** (found on CI) → The tests send such a request again (D7). Change 4's tests against the deployed Worker do not go through the proxy.

## Migration Plan

None: nothing is deployed and nothing at home changes. Rollback is removing the crate.
