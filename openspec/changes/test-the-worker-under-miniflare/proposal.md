# Proposal

## Why

The Worker's tests run it under `wrangler dev`, which puts a proxy of its own between the tests and the Worker. On CI's slower runner that proxy drops requests now and then ("Error inside ProxyWorker … Network connection lost"). It resends a dropped GET, but not a POST or a PUT, so a commit or an upload comes back as a bare 500, and the run fails for no fault of klenba's. That happened in 2 of the last 4 CI runs. Run 674 printed the proof: only the proxy's errors, none from the Worker. The move to Cloudflare (change 4) needs a CI it can trust, and its check of the deployed Worker runs the same tests. The designs of changes 2 and 3 named the fix: run the Worker without the proxy.

## What Changes

- **The Worker's tests run it under Miniflare directly,** the local Workers runtime wrangler itself uses. Run this way, it serves the Worker inside the same workerd process, with no proxy in between.
  - A small Node script starts it, with the Worker's objects, its R2 bucket and the test admin token.
  - Miniflare is pinned in a `package.json` and lockfile in `crates/klenba-worker`, at the version wrangler uses now, `5.20260930.0-alpha`.
- **The harness builds the Worker itself** (`worker-build --release --features conformance`), as `wrangler.toml`'s test environment did, then starts the script. It still stops the server and its children when the tests end.
- **The resend of dropped requests goes,** with the proxy that needed it.
- **`wrangler.toml` loses its test environment.** The script is the one test configuration, and `wrangler.toml` describes only the deployed Worker.
- **CI's `worker` job** runs `npm ci` before the tests, and no longer needs `npx wrangler`.
- **Nothing in klenba itself changes.** wrangler stays, for deploying in change 4.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None: this changes how tests run, not what klenba does. The change sets `skip_specs`.

## Impact

- `crates/klenba-worker`:
  - `package.json` and `package-lock.json`;
  - `tests/miniflare.mjs`;
  - `tests/common/mod.rs` (the harness);
  - `tests/api.rs` (where the stored files are);
  - `wrangler.toml` (no test environment);
  - `.gitignore` (`node_modules/` is already in it).
- `.forgejo/workflows/ci.yml`: `npm ci` in the `worker` job.
- The previous changes' designs, which name `wrangler dev` as the harness, are archived and stay as they were.
