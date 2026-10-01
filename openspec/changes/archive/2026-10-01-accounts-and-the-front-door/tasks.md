# Tasks

## 1. The rules and the home server

- [x] 1.1 Count failed sign-ins in the accounts store (design D4):
  - the three `AccountTx` methods;
  - the throttle as check and record over a write transaction, with the failure committed before the 401;
  - the new accounts conformance cases;
  - SQLite's `0004_auth_failures.sql` and its methods;
  - no in-memory `Throttle` or `AppState.throttle`.

  Verify:
  - the accounts suite passes on SQLite, old cases and new;
  - the server's throttle tests pass unchanged;
  - a new server test shows a throttled username still throttled after `TestServer::restart`;
  - `cargo check -p klenba-rules --target wasm32-unknown-unknown` succeeds.
- [x] 1.2 Move the admin rules into `klenba_rules::admin` (D7): username checks before an invite, the user listing with owned namespaces, disabling and quotas, with `ApiError`s. Make `klenba-server admin` use them. Verify the server's admin tests pass, and `admin invite`, `users`, `disable`, `enable` and `quota` print what they printed before.
- [x] 1.3 Add the admin routes' request and response types to `klenba-protocol` (D7). Verify a JSON round-trip test for each.

## 2. One API suite

- [x] 2.1 Create `crates/klenba-api-conformance` (D8):
  - the `Backend` trait;
  - the account helpers;
  - `api_conformance!`;
  - the 16 cases moved from `klenba-server/tests`: 14 from `accounts.rs`, and from `sync.rs` `revisions_come_in_pages_of_a_thousand` and `commit_limits`.

  Run it against a `TestServer` wrapper in the server's tests, and remove the moved tests from there. Verify:
  - `cargo test -p klenba-server` passes the 16 cases and every test that stays;
  - the total number of tests is the same as before, plus 1.1's restart test;
  - clippy passes on the workspace.

## 3. The Worker's objects

- [x] 3.1 Make `in_call` roll back only a call that dropped a transaction it wrote (D3), update the store contract's paragraph, and add the commit-then-fail route under `conformance`. Verify, under `wrangler dev`:
  - change 1's two rollback cases still roll back;
  - the new case keeps its write;
  - every other workerd test still passes.
- [x] 3.2 Add the `AccountsObject` (D2):
  - the row and value helpers shared with `DoStore`;
  - `DoAccountStore` and `DoAccountTx` for every `AccountTx` method;
  - the schema, with the failed sign-ins and the secret's table;
  - the `ACCOUNTS` binding and `wrangler.toml`'s second migration;
  - `/__conformance/accounts/<case>`;
  - the Accounts object's rollback routes: fail, abandon, and commit-then-fail.

  Verify:
  - the 8 accounts cases that need no threads or in-case rollback pass inside workerd, 1.1's included;
  - the rollback routes roll back, or keep, as D2 says;
  - the crate checks for wasm32 with no warnings.
- [x] 3.3 Add the Accounts object's calls, one per accounts and admin rule, each in `in_call`, and the typed `AccountsStub` and `NamespaceStub` (D6). Verify the crate builds natively and for wasm32 with no warnings. The calls' behaviour is verified through group 4.

## 4. The front door

- [x] 4.1 Add the front door's frame (D5):
  - the body read first on every route and answer, including 404, 401 and 413;
  - JSON errors;
  - the client's address from `CF-Connecting-IP`;
  - `now` once per request;
  - the router's table, with change 1's `/ns/` routes only in test builds;
  - clippy's `unwrap_used`, `expect_used` and `panic` lints denied outside tests.

  Verify clippy passes with them, and a native unit test of the router's table shows a production build has no `/ns/` or test route.
- [x] 4.2 Add every JSON `/v1` route through the stubs (D1, D5): health, invite lookup, signup, prelogin, login, recover, recovery bundle, account, password and recovery-key changes, devices, revoke, changes, revisions, commit and missing chunks. Verified by 4.4.
- [x] 4.3 Add the admin routes behind `KLENBA_ADMIN_TOKEN` (D7), with the hash comparison in constant time, and 404 when no secret is set. Verify native unit tests of the token check: right, wrong and missing tokens, and no secret.
- [x] 4.4 Add the test builds' instances, clock and admin token (D9), and `tests/api.rs`, which runs `api_conformance!` against the Worker under `wrangler dev`. Verify all 16 cases pass, three times in a row locally.
- [x] 4.5 Add D10's workerd tests. Verify each passes:
  - a burst of requests turned away early, each with a body, beside good requests: every good request is answered;
  - the admin routes refuse a missing or wrong token;
  - 20 concurrent invites for one username give exactly one code (D2).

## 5. End to end

- [x] 5.1 Push, and verify all four CI jobs pass on the last pushed commit. In particular, check that the `worker` job runs `tests/api.rs` and stays within the runner's 20 minutes (record its time here), and that `check` and `test-macos` run the suite against the home server.

  Done: all four jobs passed on run 662 (`119a7fb`).
  - `worker` ran `tests/api.rs` (16 of 16), `failing_case.rs` and `workerd.rs` (14) in 14 minutes, against the runner's 20.
  - `check` and `test-macos` ran the suite against the home server, 16 of 16 each, and `check` passed `cargo-deny`.
  - The run before it failed on the stored-secrets case: a SQLite journal under `wrangler dev`'s shared storage vanished between listing and reading. The case now skips such a file.

- [x] 5.2 With the owner, upgrade the home server following the design's migration plan: a backup first, the current image kept under a tag, then the new image. Verify:
  - the log shows migration 4 applied;
  - `admin users` lists everyone;
  - the owner's clients still sync.

  Done, 2026-10-01, on the owner's server (192.168.1.116):
  - `admin backup` took `20261001T075724Z` (413,785 bytes) first. The previous image is kept as `klenba-server:before-auth-failures`, and the new one was built from `2a9e1c6`.
  - The server does not log migrations by name. It applies them before serving and refuses to start if one fails. It started normally: `listening on http://0.0.0.0:8080`, then `backups on; the newest is 20261001T075724Z`.
  - `admin users` still says `yuritomanek  active  1.2 GiB of unlimited, 1 device`.
  - The owner's Linux client read its account from the upgraded server (`klenba status`), and its background sync ran at 17:54 local time, after the 17:50 restart, with no errors.
