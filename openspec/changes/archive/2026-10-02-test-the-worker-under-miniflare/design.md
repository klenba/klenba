# Design

## Context

- **The harness now** (`crates/klenba-worker/tests/common/mod.rs`):
  - it starts `npx --yes wrangler@4 dev --env test` once per test binary, on a free port, through an `sh` wrapper that stops it, and its process group, when the tests end or the wrapper is stopped;
  - wrangler's test environment builds the Worker with the `conformance` feature, and sets the object bindings, the R2 bucket and the admin token;
  - the harness resends a request wrangler's proxy dropped, but the shared suite goes through the real API client, which cannot.
- **What CI showed** (run 674, which printed wrangler's errors): every failure was "Error inside ProxyWorker … Network connection lost", on commits, uploads, sign-ins and invites. wrangler recovered GETs on a second attempt. The Worker logged nothing wrong.
- **What a spike showed** (local, outside the repo):
  - Miniflare `5.20260930.0-alpha`, the version wrangler 4.145 depends on, runs `worker-build`'s output (`build/index.js` and `build/index_bg.wasm`) directly;
  - this goes through `convertV4MiniflareOptions`, with `modulesRoot` set to `build/`;
  - with SQLite objects, the R2 bucket and the admin token, it answered health, an admin invite, a namespace call and a JSON 404 correctly;
  - the old option for where storage goes was ignored, and it used a temporary directory.

## Goals / Non-Goals

**Goals:**

- The Worker's tests reach it with no proxy in between, so CI fails only for faults in klenba.
- One test configuration, not two.

**Non-Goals:**

- Changing the tests or the suite. Every test stays as it is. The Worker changes only where running without the proxy showed a fault (D5).
- Deploying, which keeps wrangler (change 4).

## Decisions

### D1. Miniflare, run by a Node script

- **`tests/miniflare.mjs`** takes the crate's directory, a port and a storage directory, and starts Miniflare:
  - the Worker's modules, an ES module and the compiled WebAssembly, rooted at `build/`;
  - `NAMESPACE` and `ACCOUNTS` as SQLite-backed Durable Objects;
  - the `CHUNKS` R2 bucket;
  - `KLENBA_ADMIN_TOKEN` as a plain binding;
  - the same compatibility date as `wrangler.toml`.

  It prints `ready on <url>` when it serves.
- **Storage goes in a directory the harness chooses,** under `CARGO_TARGET_TMPDIR`, through Miniflare 5's own setting for where storage goes, `resourcePersistencePath`. The stored-secrets test reads every file there instead of `.wrangler/state/v3/do/`.
- **Miniflare is pinned exactly,** in `crates/klenba-worker/package.json` with its lockfile, at the version wrangler 4.145 uses. Moving it is a deliberate commit.
- **Alternative: keep wrangler, and resend in the suite's client.** Rejected. The API client would have to learn resending for the tests' sake, and a resent POST is not always harmless.

### D2. The harness

- **It builds the Worker** with `worker-build --release --features conformance` before starting the script. That is what `wrangler.toml`'s test environment did, and it is quick with a warm cache.
- **It installs Miniflare when it is missing,** with `npm ci`. It fails with a clear message when Node.js, npm or `worker-build` is missing.
- **It starts `node tests/miniflare.mjs` through the same `sh` wrapper,** which stops the process group when the tests end, or when the wrapper is stopped.
- **It waits for the Worker to answer,** as now.
- **The log is `miniflare-<test binary>.log`,** under `CARGO_TARGET_TMPDIR`. CI's failure step prints its errors.
- **`resend` and its use go,** with the proxy they worked around. Requests have a timeout, as before.

### D3. One configuration

- **`wrangler.toml` loses its `[env.test]` sections.** The script is the test configuration, and `wrangler.toml` describes the deployed Worker alone.
- **Nothing reads the test environment any more.** A manual `wrangler dev` still runs the default environment.

### D4. CI

- **The `worker` job runs `npm ci` in `crates/klenba-worker` before the tests.** npm's cache is already kept between runs.
- **It no longer runs `npx wrangler`.** The failure step prints the Miniflare logs instead of wrangler's.

### D5. A refused upload's body is read before the answer (found while building)

- **The fault:** without the proxy, one suite case failed every time. Alice's upload into Bob's namespace got its 403 before its body was read. The bytes left unread broke the connection, and the next request the client sent on it, a download, failed with no HTTP status at all.
  - Through wrangler's proxy, the proxy took the rest of the body, which hid this. So did curl, which stops sending when an answer comes. Change 3's design had concluded from that, wrongly, that the Worker answering early was harmless.
  - A deployed Worker serves clients without that proxy.
- **The fix:** after an upload route answers, the Worker reads whatever R2 did not take of the body, discarding it, before the answer goes out. That covers a refusal (401, 403, 413), a chunk already stored (204), and a body that is not an envelope (400).
  - The bytes are piped to a sink in JavaScript, never through the Worker's memory.
  - An upload R2 stored has no body left, and nothing to read.

## Risks / Trade-offs

- **[Miniflare is an alpha release]** → It is the one wrangler itself runs today, pinned. The tests would show a bad bump.
- **[The tests no longer exercise wrangler's dev server]** → Nothing klenba ships runs on it. Change 4's check runs the suite against the deployed Worker, on Cloudflare itself.
- **[A second copy of the Worker's bindings, in the script]** → If `wrangler.toml` gains a binding and the script does not, the tests fail at once, with the binding named.

## Migration Plan

None: tests only.
