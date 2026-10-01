# Design

## Context

- **What change 1 left** (`namespace-on-a-durable-object`, archived):
  - `klenba-worker` holds one Durable Object class, `NamespaceObject`, whose calls are reachable from outside at `/ns/<id>/<call>`;
  - each call runs inside `in_call`, which rolls the call back when it answers an error or drops a transaction it wrote without committing;
  - tests run under `wrangler dev`, one Worker per test binary, with the `conformance` feature adding test-only routes;
  - the design recorded two rules for this change: the Worker's request paths must not panic, and every route reads its request body before answering.
- **The home server's front door** (`klenba-server/src/http`): axum handlers sign the device in (`accounts::authenticate`: the token's hash, then the user, their device and their mounts), check the namespace is mounted, call the namespace service, and answer the protocol's types, with errors as `ErrorBody`. `account` adds up the usage of the namespaces the user owns.
- **The throttle** (`klenba-rules/src/throttle.rs`) keeps failure times in memory per key (`ip:<address>`, `user:<name>`): 10 within 15 minutes. It is checked before, and recorded after, a failed login, recover, recovery-bundle fetch or wrong current password.
- **Admin** (`klenba-server/src/admin.rs`): `invite` (username checks, then `accounts::create_invite`), `users` (listings, with usage read from each namespace), `set_disabled`, `set_quota`. They are generic over the store traits but live in the server.
- **The API tests** (`klenba-server/tests`): they use the real `klenba_client::api::Client` against an in-process `TestServer`. They reach past the API only to create invites, move the clock (4 places), set quotas or disable users (through `admin`), add mounts (for the chunk and `wait` tests), and read the data directory's files (the hashes test). `Client` joins its base URL and a path by plain concatenation, so a base with a path prefix works.
- **The home server's migrations** run through sqlx, which refuses to start on a database holding a migration the binary does not know.
- **`wrangler dev`** sets `CF-Connecting-IP` to the caller's address, as Cloudflare does, and keeps Durable Object storage under `.wrangler/state/v3/do/`.

## Goals / Non-Goals

**Goals:**

- Clients cannot tell the Worker from the home server on any JSON route, shown by the same tests passing against both.
- A front door built so that it does not panic, and does not answer before reading a body.
- One throttle implementation, in the rules, stored, and tested on both backends.

**Non-Goals:**

- Chunk upload and download, `wait`, R2, and cleanup alarms (change 3).
- Deploying, the command that calls the admin routes, exporting and importing the home server's data, and DNS (change 4).
- Caching sign-ins in the Worker, or any other speed work: measured first, in change 4.
- Shared folders: mounts other than a user's own namespace are still only made by tests.

## Decisions

### D1. Two kinds of object, and the Worker in front

```text
 client --> Worker: read body --> route --> Accounts object: authenticate
                                        --> mounted? else 403
                                        --> namespace object: the call
                                        --> answer (or ErrorBody)
```

- **One `AccountsObject`, named `accounts`.** In test builds each test has its own (D9).
- **The `NamespaceObject`s from change 1,** one per namespace ID, unchanged except for D3.
- **The Worker holds no state.** For each request it reads the body, routes, and composes calls to the objects. The account route's usage is the sum over the namespaces the user owns, read from each namespace object, as the home server does.
- **Alternative: the Worker forwards account routes to the Accounts object whole,** letting the object answer the client directly. Rejected: the Worker would still have to sign in namespace routes itself. Two places would then parse client requests, and only one of them would hold the body-first rule.

### D2. The Accounts object's storage

- **The server's account tables, unchanged:** users, invites, devices, namespaces (with their owner), mounts. Also the failed sign-ins (D4), and a one-row table for the server secret. The secret is made from the operating system's random numbers the first time prelogin needs it. Change 4 replaces it with the home server's, so the fake salts of unknown usernames stay the same across the move.
- **`DoAccountStore` and `DoAccountTx` implement `AccountStore` and `AccountTx`** the way change 1's `DoStore` does: pass-through transactions, rows read through raw cursors, and the same mark for a transaction that wrote and was dropped. The helpers both stores use for rows and values move to one module.
- **Each call runs in `in_call`.** There is one call per accounts rule: invite lookup, signup, prelogin, login, recover, recovery bundle, authenticate, account, the two changes, devices, revoke, owned namespaces, and the admin rules (D7). Each takes the protocol's request type where there is one, plus `now` and the client's address where the rule uses them.
- **The accounts conformance suite runs inside workerd,** each case in a fresh object at `/__conformance/accounts/<case>`, as change 1 does for namespaces. 8 of its 11 cases run this way.
- **The other 3 are checked between requests, as in change 1:**
  - `writes_are_serialized` races threads; on the Worker, 20 concurrent invites for one username give exactly one code;
  - `uncommitted_writes_roll_back` and `a_failed_signup_leaves_nothing` drop a write and then read it within one case; the Accounts object gets change 1's rollback routes (fail, abandon, and D3's commit-then-fail), checked through invite lookups.

### D3. A call keeps what it committed

- **`in_call` rolls back only when a transaction that wrote was dropped without committing.** An error answer alone no longer rolls back. A call that drops a written transaction still rolls back. It answers its own error if it had one, and otherwise an internal error, as before.
- **Why:** a failed sign-in commits its count and then answers 401 (D4). Rolling back every error answer would throw the count away. SQLite keeps a committed transaction whatever the caller answers next, so this also brings the two backends closer.
- **What still differs:** a call that commits one transaction and then drops another loses both on a Durable Object, and keeps the first on SQLite. No rule does this. The store contract's paragraph on per-call atomicity says so.
- **Change 1's rollback tests stay as they are:** their failing call writes without committing. A third route commits a write and then fails, and its write must remain.

### D4. Failed sign-ins in the accounts store

- **`AccountTx` gains three methods:** record a failure for a key at a time; return a key's failures since a time; delete failures older than a time.
- **The throttle becomes two functions over a write transaction.**
  - Check: 429 with the wait, when the username's or the address's key has 10 failures within the window.
  - Record: one failure for each key, deleting those older than the window.
  - The rules check before verifying. They then commit the failure before answering 401, inside the sign-in's own write transaction, so concurrent attempts are counted one after another.
- **The keys, the 10, the 15 minutes and the 429 with `Retry-After` stay as they are.** The in-memory `Throttle`, and `AppState.throttle`, go.
- **SQLite:** migration `0004_auth_failures.sql`, with a table of `(key, at)` and an index on both.
- **New conformance cases:** failures count per key within the window, older ones do not count, and deleting removes only the old.
- **Alternative: keep the throttle in the object's memory, and in the home server's.** Rejected, as discussed: Cloudflare unloads idle objects within minutes, which would reset the counts.

### D5. The front door

- **The body comes first, on every route and every answer, including 404, 401 and 413.** The Worker reads the whole body before it routes. A body over the protocol's limit is still read to its end, then answered 413. The objects only ever get bodies the Worker built in memory, never a client's stream.
- **What the rule guards against, as found while building this change:**
  - The Worker answering before reading a body is harmless in workerd: the experiment, a tokenless commit or an oversized body turned away unread, left every request answered.
  - The hazard is an object answering before reading a body streamed to it through the Worker. workerd then logs "Can't read from request stream after response has been sent", and that request fails with a 500. That is how change 1 met it.
  - Reading first keeps the Worker clear of both, and it matters most in change 3, whose uploads must not stream a client's body into an object that may refuse it.
- **The routes are the home server's `/v1` routes, minus chunk bytes and `wait`.** They take the same inputs and give the same statuses and bodies. An unknown route answers a JSON 404.
- **Sign-in:** `Authorization: Bearer <token>` goes to the Accounts object's authenticate call. That gives the same 401 for a missing, unknown or revoked token, and 403 for a disabled user. Then the mounted check gives 403, as `AuthDevice::check_mounted` does.
- **The client's address** comes from `CF-Connecting-IP`. When the header is missing, which only happens outside Cloudflare, it is the unspecified address, so all such requests share one throttle count.
- **`now`** is the Worker's clock in whole seconds, taken once per request and passed to every call. In test builds it comes from the instance's clock (D9).
- **No panics:** clippy's `unwrap_used`, `expect_used` and `panic` lints are denied in the crate outside tests. The panic hook still logs anything that gets through.
- **Change 1's `/ns/<id>/<call>` routes** remain only in test builds.

### D6. How the Worker calls the objects

- **Typed stubs in `klenba-worker`, `AccountsStub` and `NamespaceStub`,** with one method per call. They send JSON over the object's `fetch` to an internal URL, and turn an `ErrorBody` answer back into the same `ApiError`. A rule's error reaches the client with its code, message and status unchanged.
- **Change 1's object routes and wire types stay. They gain the stub as their only caller.**
- **Alternative: Durable Object RPC.** workers-rs 0.8.7 has no RPC for Durable Objects written in Rust, so `fetch` it is.

### D7. Admin routes

```text
POST /v1/admin/invites                 {username}            -> {code, expires_at}
GET  /v1/admin/users                                         -> [{username, disabled, usage_bytes, quota_bytes, devices}]
PUT  /v1/admin/users/<username>/disabled  {disabled}         -> 204
PUT  /v1/admin/users/<username>/quota     {quota_bytes|null} -> 204
```

- **The admin token is a Worker secret, `KLENBA_ADMIN_TOKEN`,** sent as `Authorization: Bearer`. The Worker compares the SHA-256 of what was sent with that of the secret, in constant time. A missing or wrong token gets 401, like a device token. Without the secret, every admin route answers 404, so a deployment without one has no admin surface.
- **The body comes first here too (D5).**
- **The rules move from `klenba-server/src/admin.rs` to `klenba_rules::admin`:** the username checks before an invite, the user listing, disabling and quotas. The listing gives each user's owned namespaces, and each backend adds their usage: the home server from its store, the Worker from the namespace objects. Errors are `ApiError`s; the CLI prints their messages as before.
- **The types go in `klenba-protocol`,** since change 4's command will send them.
- **Only the Worker gets these routes.** The home server keeps its CLI, and gains no admin surface over HTTP before it is retired.

### D8. One API suite, `klenba-api-conformance`

- **A crate that is never published,** depending on `klenba-client` (its API client), `klenba-core`, `klenba-protocol` and tokio. The tests use it as a dev-dependency.
- **A `Backend` trait:**
  - `url()`;
  - `invite(username) -> Result<code, message>`;
  - `set_quota(username, quota)` and `set_disabled(username, disabled)`;
  - `advance_clock(seconds)`;
  - `stored_files()`, the files where the backend keeps its data, for the test that no secret is stored.
- **Helpers move with it:** `Account`, sign-up, redeeming an invite, and logging in again.
- **`api_conformance!(make)`** expands to one test per case, each with a fresh backend from `make`.
- **The home server's tests run it against a `TestServer`,** through a small wrapper in its tests, since the trait and `TestServer` live in different crates. The Worker's run it under `wrangler dev` (D9).
- **The cases:**
  - 14 of `accounts.rs`'s 16 tests, keeping their names;
  - `revisions_come_in_pages_of_a_thousand` and `commit_limits` from `sync.rs`.
- **Staying with the home server:**
  - the two trusted-proxy tests (the Worker has no proxies to trust);
  - the restart test for the spec's new scenario (D10);
  - the chunk, quota and `wait` tests, which change 3 moves.

### D9. Test builds of the Worker

- **Instances.** In test builds a base URL of `http://127.0.0.1:<port>/__test/<instance>` is accepted. The Worker strips the prefix, and the instance names the Accounts object, `accounts/<instance>`. Each test then has its own users and its own failed sign-in counts, although every test comes from `127.0.0.1`. Namespace objects need no prefix, since their IDs are random.
- **The clock.** Each instance's Accounts object keeps the instance's own clock. It stands still from its first use until a test moves it, as the home server's test clock does, so a test's timings do not depend on how fast the requests go. `POST /__test/<instance>/__clock {advance}` moves it, and the Worker takes the instance's `now` from it at the start of each request.
- **The admin token.** The test environment sets `KLENBA_ADMIN_TOKEN` as a plain variable, so the suite goes through the real admin routes.
- **Stored files** are every file under the crate's `.wrangler/state/v3/do/`.
- **All of this is behind the `conformance` feature;** production builds have none of it.

### D10. Tests beyond the suite

- **On the home server:** a throttled username stays throttled after `TestServer::restart`, which is the spec's new scenario.
- **In workerd, besides the suite and the accounts cases:**
  - a burst of requests turned away early, each with a body (no token, an unknown route, too large), next to good requests, leaves every good request answered;
  - the admin routes refuse a missing or wrong token;
  - a call that commits and then fails keeps its write (D3).
- **Natively, as unit tests:**
  - the router's table (production builds have no `/ns/` or test routes);
  - the admin token check, including the 404 when no secret is set.

### D11. CI

- **The suite against the Worker is a third test binary in `klenba-worker` (`tests/api.rs`),** so the `worker` job's `cargo test -p klenba-worker -- --ignored` runs it with no change to the job. Each binary starts its own `wrangler dev`, about 15 seconds once `worker-build`'s output is cached.
- **The suite against the home server runs in `check` and `test-macos`,** as part of `cargo test --workspace`.
- **The `worker` job's time is watched:** run 656 took 16 minutes from cold caches against the runner's limit of 20.

## Risks / Trade-offs

- **[Every request goes through the one Accounts object]** → One object handles requests one at a time. That is ample for a household, and a cache of sign-ins in the Worker can come later if measurements in change 4 call for one.
- **[Two hops per request, Worker to Accounts to namespace]** → They add latency where the Accounts object lives far from the client. Change 4 measures it before moving.
- **[Test-only hooks make the Worker under test differ from the deployed one]** → They are limited to instances, the clock and the admin token's source, and the router's table test checks production builds have none of them.
- **[The admin routes are public]** → They are 404 unless the secret is set. The secret should be long and random: change 4's command makes one as `admin backup-key` does, and compares only hashes, in constant time.
- **[D3 keeps an error-answering call's committed writes]** → That matches SQLite. The one remaining difference (D3) is in the store contract, and the conformance cases run on both backends.
- **[The `worker` job nears its 20-minute limit]** → Its cache is warm after run 656. If it still runs long, the suite binary and the failing-case binary can share a build step.
- **[The home server's migration blocks running an older image]** → See the migration plan.
- **[`wrangler dev`'s proxy drops requests under load on CI]** (found in CI) → The harness resends a dropped request, and so does the front door's burst test. The shared suite's Worker run goes through the real API client, which does not, so a slow run could still fail it; it passed in every CI run while this change was built. If it starts failing, the tests should reach the Worker without wrangler's proxy rather than resend more.

## Migration Plan

- **The home server:**
  1. Before upgrading, take a backup (`klenba-server admin backup`), and keep the current image under a tag.
  2. The new image applies `0004_auth_failures.sql` on start. Failed sign-in counts start empty, as after any restart today.
  3. To roll back, sqlx will not start the old image on a database that has migration 4. So drop the `auth_failures` table and delete version 4 from `_sqlx_migrations`, or restore the backup, then run the old image.
- **The Worker** is still not deployed. Its new Durable Object class comes with a second `wrangler.toml` migration (`new_sqlite_classes = ["AccountsObject"]`).
