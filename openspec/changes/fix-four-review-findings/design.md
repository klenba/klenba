# Design

## Context

The review is `docs/review-2026-10-02.md`. Its findings, checked against the code:

- **Bodies on the Worker.** `lib.rs` reads every non-upload body whole (`body::Body::read`, an `arrayBuffer()` into JavaScript memory) before it routes the request. The front door's `json()` checks the 16 MiB limit only afterwards. Uploads stream into R2, need a declared length, and are capped at 8 MiB + 58 bytes. The home server caps bodies while reading them (axum's `DefaultBodyLimit`).
- **Answering before reading a body** broke the client's next request on that connection under Miniflare, during the third Worker change. The front door's `drain()` pipes a refused upload's body into a discarding stream before answering.
- **Usernames.** `login`, `recover` and `recovery_bundle` in `klenba-rules` call `throttle::check` with the username as given, and record a failure under `user:<username>`. Only `signup` calls `validate_username`.
- **The root.** `commit`'s `create` refuses an ID that `tx.entry()` finds. The root has no row. `parent_is_live_folder` treats it as a folder.
- **Logout.** `account::logout_with`:
  1. revokes the device;
  2. stops the service;
  3. deletes the keys;
  4. calls `sync::forget`, which removes the folder's `.klenba` whole.

  A stash slot, `.klenba/tmp/move-<id>/<name>`, holds an item moved aside mid-sync. `Applier::recover` puts stashed items back from the state's stash rows, on the disk alone, at the start of each sync run.

## Goals / Non-Goals

**Goals:**

- No anonymous request makes the Worker hold more than about 16 MiB of its body.
- No username that cannot exist is ever written to storage.
- No entry with the root's ID can exist.
- Logout never loses a file, with or without the server.

**Non-Goals:**

- The review's other findings, including the per-username lockout, which the `accounts` spec requires as it stands.
- Limits on the number of chunk IDs per request: authenticated, and a separate change.
- Measuring the Worker's memory in the tests: Miniflare does not enforce the 128 MB isolate limit, so the bound holds by construction (D1), and the tests check behaviour.

## Decisions

### D1. The Worker reads a body only up to the limit

- **`body::Body::read_limited(req, limit)`** replaces `Body::read` in `lib.rs`, with `MAX_JSON_BODY` as the limit:
  - a declared `Content-Length` over the limit: the body is drained, as `drain()` does, and refused at once. Nothing of it is kept;
  - otherwise the body stream is read chunk by chunk into JavaScript memory, counting. Once the count passes the limit, the rest is drained without being kept, and the request is refused;
  - the refusal is the front door's own: 413 `too_large`.
- **Draining rather than cutting the stream off,** so the connection stays usable for the client's next request. Draining costs time on a large body, not memory.
- **The front door's `json()` check stays,** as a second line.
- *Instead:* the review's fix, refusing any non-GET request without a declared length. That would refuse a DELETE sent without a body, as `klenba devices revoke` sends one.

### D2. A username that cannot exist counts against the address only

- **`throttle::check` and the failure record take the username as an `Option`.** `None` means the address alone.
- **`login`, `recover` and `recovery_bundle` validate the username first.** An invalid one is passed on as `None`, and answered exactly as an unknown username is answered in each call.
- **`prelogin`** stores nothing and keeps answering a stable fake salt, so it is unchanged.

### D3. The root is refused by ID

`create` fails with `exists` when its entry ID is `EntryId::ROOT`, before anything else is checked. The root always exists, so `exists` is the true answer, and a client reads it as for any taken ID.

### D4. Logout puts parked items back first, and never deletes one

- **Recovery without a sync run.** `Applier::recover`'s body becomes a function of the folder, the state and the synced tree, so logout can call it without a client or keys. It needs no server.
- **The new order of `logout_with`:**
  1. open the session, and take the sync turn, so no sync runs meanwhile;
  2. put back parked items. If any cannot go back, refuse, naming where they are. Nothing has changed: the device is still signed in, and the service still installed;
  3. then, as now: revoke the device (or with `--force` carry on without the server), stop the service, delete the keys, forget the sync state, remove the configuration.
- **`forget` refuses to delete `.klenba` while a stash slot holds anything.** It names the paths, as a last line in case anything else ever calls it.

### D5. Tests

- **Worker, under Miniflare:**
  - a body declaring 64 MiB is answered 413, and the requests beside it are answered;
  - a chunked body over 16 MiB, without a declared length, is answered 413;
  - a small chunked JSON body is accepted;
  - the existing `MAX_JSON_BODY + 1` case keeps its 413.
- **Usernames:**
  - a case in the shared API suite, so both servers run it: login, recover and recovery-bundle with a 1 MiB username are answered as an unknown username is;
  - ten of them from one address then throttle that address;
  - a `klenba-rules` accounts conformance case checks that no failure is stored under the long name.
- **The root:** a `klenba-rules` namespace conformance case, run on SQLite and on a Durable Object: creating the root fails with `exists`.
- **Logout,** in `klenba-client`'s tests against a test server:
  - a sync stopped right after a stash (`Options { stop_after }`), then `logout`: the file is back and `.klenba` is gone;
  - the same with `--force` and the server stopped;
  - with the file's place taken, logout fails naming the stash, and the configuration, keys and stash remain.

## Risks / Trade-offs

- **[A drained 100 MB body still takes the Worker's time]** → It holds no memory, and Cloudflare bills the request's CPU, not its bytes. Rate limits at the edge are the owner's option if it is ever abused.
- **[Logout now waits for a running sync]** → It says so, as `klenba sync` does while the daemon runs. A sync finishes or pauses.
- **[An invalid username no longer counts against itself]** → It counts against the address, which is the limit that matters for a name no account can have.

## Migration Plan

Nothing to migrate.
- The owner redeploys the Worker, and installs the new client.
- The home server gets the fixes when its image is next built, if it is ever started again.
