# Tasks

## 1. Miniflare

- [x] 1.1 Add `crates/klenba-worker/package.json` and `package-lock.json`, pinning `miniflare` at `5.20260930.0-alpha`, and `tests/miniflare.mjs` (design D1), with storage in the directory it is given. Verify: run by hand, it serves the conformance build, answers `/v1/health`, an admin invite and a namespace call, and keeps its files in that directory.

## 2. The harness

- [ ] 2.1 Change the harness (D2):
  - build with `worker-build`;
  - `npm ci` when Miniflare is missing;
  - start the script through the `sh` wrapper;
  - log to `miniflare-<binary>.log`;
  - remove `resend` and its uses;
  - point the stored-secrets hook at the storage directory.

  Remove `[env.test]` from `wrangler.toml` (D3). Verify:
  - all three test binaries pass, three times in a row locally;
  - no Worker or workerd process is left running after them, or after a run stopped with a timeout.

## 3. CI

- [ ] 3.1 Run `npm ci` in the `worker` job, and print the Miniflare logs on failure (D4). Verify all four jobs pass on the last pushed commit, and record whether any request was dropped.
