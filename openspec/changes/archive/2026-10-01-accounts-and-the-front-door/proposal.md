# Proposal

## Why

The server is moving to Cloudflare in four changes:
1. the namespace object (done);
2. accounts and the API's front door;
3. chunks in R2, cleanup alarms and waiting;
4. the move itself.

This is the second. The Worker can hold a namespace but cannot yet sign anyone in, and its routes are the internal calls, not the API the clients speak. Before change 4 points the clients at it, the Worker has to answer the same `/v1` API as the home server, and there has to be evidence that it answers it the same way. On Cloudflare there is also no box to run `klenba-server admin` on, so the Worker needs its own way to invite people and manage users.

One gap also shows up in moving accounts. Failed sign-ins are counted in memory. That is fine at home, where the server rarely restarts. Cloudflare unloads an idle object within minutes, and each time the counts would start again, letting a slow guesser make several times the attempts the spec allows.

## What Changes

- **An Accounts object:** one Durable Object, by name, holding users, devices, invites, mounts, which user owns each namespace, the failed sign-in counts and the server secret, on its own SQLite.
- **The API's front door, in the Worker:** every JSON route of `/v1`, the same as the home server's. They are health, invite lookup, signup, prelogin, login, the two recovery routes, the account, password and recovery-key changes, devices, and the namespace routes for changes, revisions, commit and missing chunks.
  - It reads each request's body before anything else, checks the device token with the Accounts object on every request, checks the namespace is mounted for the user, and calls that namespace's object.
  - It takes the client's address from `CF-Connecting-IP`.
  - Chunk upload and download and `wait` stay for change 3.
  - The namespace objects are no longer reachable from outside, except in test builds.
- **Admin routes on the Worker,** behind a secret admin token: invite, list users, disable, enable and set a quota, the same rules as `klenba-server admin`. The command that calls them from the owner's computer comes in change 4.
- **Failed sign-ins are counted in the accounts store, on both backends.** They survive a restart of the home server and the unloading of the Accounts object. The home server gets a database migration for them.
- **`klenba-rules`:**
  - the throttle works through the accounts store;
  - the admin rules move here from the server, so both backends share them;
  - the accounts conformance suite gains cases for the counts.
- **A call on a Durable Object keeps what it committed when it answers an error.** It still rolls back a transaction it dropped unsaved. This makes it work like SQLite, which a failed sign-in needs: its count is committed, then it answers 401.
- **One API test suite for both backends:** a new crate, `klenba-api-conformance`.
  - The home server's black-box API tests move into it: 14 of its 16 account tests, and the two sync tests that use no chunk bytes.
  - It runs against the home server in-process, and against the Worker under `wrangler dev`.
  - The two tests about trusted proxies stay with the home server. The chunk and `wait` tests follow in change 3.
- **Test builds of the Worker** give each test its own Accounts object and a clock it can move forward.
- **CI:** the `worker` job also runs the suite against the Worker.

## Capabilities

### New Capabilities

None yet. The admin routes and the Worker's front door are reachable only once the Worker is deployed. Their specs come with change 4, which deploys it and adds the command that calls the admin routes.

### Modified Capabilities

- `accounts`: login throttling keeps its counts across a restart of the server.

## Impact

- `crates/klenba-rules`:
  - the throttle on the accounts store, and its conformance cases;
  - the admin rules, moved from `klenba-server`.
- `crates/klenba-server`:
  - a migration for the failed sign-in counts;
  - no in-memory throttle;
  - `admin` uses the shared rules;
  - the API tests move into the new crate.
- `crates/klenba-protocol`: request and response types for the admin routes.
- `crates/klenba-worker`:
  - the Accounts object and its storage;
  - the front door, the admin routes and the test-only routes;
  - the per-call change;
  - `wrangler.toml`'s new class and migration.
- New: `crates/klenba-api-conformance`.
- `.forgejo/workflows/ci.yml`: the suite in the `worker` job.
- The home server: one new migration, applied on start. Clients don't change.
