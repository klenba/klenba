# Design

## Context

- **The Worker so far** (changes 1 and 2, archived):
  - The front door serves every JSON route of `/v1` through typed stubs to the Accounts object and the namespace objects. It reads every body whole first.
  - Each object call runs in `in_call`, polled once. A call that would wait fails: "the rules waited inside a call".
  - Namespace objects keep chunk bytes in a `MemoryBlobs`, a stand-in until now.
- **The home server's chunks** (`klenba-server/src/chunks.rs`, `blob/s3.rs`):
  - Chunks live in R2, under `chunks/<namespace>/<chunk id>.<suffix>`. Every write takes a new random suffix, so a write never replaces bytes a record points at.
  - An upload checks the size (at most `MAX_CHUNK_BODY`) and the envelope header. It answers at once if the chunk is stored, and otherwise stores the bytes. It then reads the owner's quota and the usage of the owner's other namespaces, and records the chunk. Bytes not needed in the end are discarded.
  - A download asks for the chunk's name, then reads the bytes.
- **The rules' `cleanup` and `sweep`** (`klenba-rules/src/namespace/chunks.rs`) each mix the two kinds of work:
  - `cleanup` removes stale chunk rows in one transaction, then deletes their bytes.
  - `sweep` lists the namespace's bytes, asks the database about each, and deletes the unrecorded.
  - The home server runs `cleanup` every hour and `sweep` once a day, from a loop in `serve`.
- **`wait`** (`klenba-server/src/sync.rs`) answers at once for namespaces already past their cursor. Otherwise it waits on the local notifier until a commit or the timeout: 50 seconds by default, at most 90. Each client keeps one `wait` open per namespace, all day, renewing it every 50 seconds.
- **workers-rs 0.8.7:**
  - it has R2 (put, get, delete, list with each object's upload time), `Delay` for sleeping, and Durable Object alarms;
  - its R2 types are not `Send`, so they cannot implement the rules' `BlobStore` trait, whose futures must be.
- **Cost on the Paid plan, decided while exploring:**
  - a Durable Object is billed for wall-clock time while it holds a request, which would cost about $4 a month for each always-watched namespace after the first;
  - a Worker waiting on a timer is not billed for the wait;
  - object requests cost $0.15 per million beyond the million a month included.

## Goals / Non-Goals

**Goals:**

- The Worker serves the whole API clients use, and the shared suite shows it.
- No chunk is copied in the move, because the Worker uses the home server's bucket and keys.
- The home server's behaviour does not change.

**Non-Goals:**

- Deploying, the real bucket's binding, exporting and importing the database, and DNS (change 4).
- Notifying clients faster than about 10 seconds, or by WebSocket.
- Moving the home server's database backups. A Durable Object has its own point-in-time recovery, which change 4 weighs.

## Decisions

### D1. Chunk bytes go between the Worker and R2, never through an object

```text
 PUT  .../chunks/<id> --> sign in, Content-Length too large? --> mounted?
        --> namespace object: missing? -- no --> 204 (body unread)
        --> R2 put chunks/<ns>/<id>.<new suffix>, the request's stream as it is
        --> read back the first 58 bytes: an envelope? -- no --> R2 delete, 400
        --> Accounts object: owner's quota --> namespace objects: usage elsewhere
        --> namespace object: record --> recorded: 204
                                     --> already stored: R2 delete, 204
                                     --> over quota: R2 delete, 507
 GET  .../chunks/<id> --> sign in, mounted? --> namespace object: name, or 404
        --> R2 get, streamed to the client
```

- **The same flow, statuses and errors as `chunks::upload` and `chunks::download`.** An upload's error after storing the bytes deletes them, and a failed delete is only logged, since the sweep removes leftovers.
- **The key comes from one function.** `chunks/<namespace>/<file name>` moves from the server's S3 store to `klenba_rules::blob`, where both stores use it.
- **R2 is called directly, through a small `r2` module in the Worker, not through `BlobStore`.** Its types are not `Send`. Also, nothing that touches bytes may run inside a call (D2), so the trait would buy nothing.
- **An upload's body streams into R2, and the Worker never holds it.** (Changed while building; the plan was to read it whole first, as every other body is.)
  - R2 takes the incoming request's own stream. The request's `Content-Length` gives the length R2 needs, so an upload without one is 400. One over `MAX_CHUNK_BODY` is 413, turned away unread. That is harmless when the Worker answers, unlike when an object does.
  - The envelope's header is then read back from what was stored: its first 58 bytes. Bytes that are not an envelope are deleted, and answered 400, so nothing is recorded.
  - **Why:** an instance has 128 MB, and a client uploads up to 8 chunks of up to 8 MiB at once. While the suite ran concurrent uploads with bodies held whole, workerd stopped the instance. At first that took dozens of requests with it. With the bodies in JavaScript's memory rather than copied into WebAssembly's, it still failed about one run in four. Streamed, it passed every time.
  - **One difference from the home server:** an upload of a chunk already stored is answered 204 before its envelope is checked. The home server checks the envelope first.
  - Every other body is still read whole first, and kept in JavaScript's memory, never copied into WebAssembly's, which only grows. A JSON body is copied in only when parsed.
  - The bytes never go into an object. Change 2 found that an object answering before it has read a streamed body fails that request.
- **A download hands R2's body to the response unread,** so its bytes never pass through the Worker either. A record whose bytes are missing is a 500, logged, as on the home server.
- **The quota needs a new Accounts call,** returning the namespace's owner's quota and other namespaces (`accounts::namespace_quota`), or none.
- **The namespace object no longer keeps chunk bytes.** Its `Namespace` gets a blob store that refuses every use, so any rule that still reached for bytes would fail loudly.

### D2. `cleanup` and `sweep`, each in two steps

- **`klenba-rules` gains the database steps:**
  - `forget_stale_chunks(now)`: removes, in one write transaction, the chunks no committed revision references that were stored before the cutoff, lowers usage, and returns their IDs and names;
  - `unrecorded(blobs, now)`: given listed bytes, returns, in one read transaction, those older than the cutoff whose name no chunk records.
- **`cleanup` and `sweep` stay, composed of these steps and the byte work,** in the same order as now. The home server and the conformance cases call them as before.
- **A namespace object runs each database step as one call, and the byte work outside any call:** R2 deletes after `forget_stale_chunks`, and an R2 list before `unrecorded`.
- **Alternative: let a call wait for R2.** Rejected: another request could then run in the middle of a call, which the polled-once rule exists to prevent.

### D3. Each namespace object cleans up after itself, by alarm

- **Armed** when the object records a chunk or answers which chunks are missing (an upload is coming), unless an alarm is already set, for 25 hours later. That is just past both cutoffs, a day each.
- **The alarm runs, in order:**
  1. `forget_stale_chunks` as one call, then deletes their bytes;
  2. lists `chunks/<ns>/` in R2, page by page;
  3. `unrecorded` as one call, then deletes those.
- **Re-armed for 25 hours later** if the namespace recorded a chunk since the alarm was set. The object keeps that time in its `state` table. An idle namespace's alarm stops, and costs nothing.
- **A failed run:** the alarm returns an error, and Cloudflare retries it with backoff. Deletes are safe to repeat.
- **Alternative: a cron trigger on the Worker that lists every namespace and fans out.** Rejected: it touches every namespace, idle or not, and needs a listing from the Accounts object. An alarm needs neither.

### D4. `wait` at the front door, checking every 10 seconds

- **`POST /v1/wait`** signs in, and checks that every namespace named is mounted (403 otherwise). An empty map is 400. The timeout is the request's (default 50 seconds), capped at 90.
- **It reads each namespace's sequence value from its object at once.** If any is past its cursor, it answers with all that are.
- **Otherwise it sleeps (`Delay`) for 10 seconds, or whatever remains of the timeout, and checks again.** It answers as soon as a check finds one past its cursor, or with an empty list at the timeout.
- **Cost:** about 6 checks per namespace per 50-second wait, about 9,000 object requests a day for an always-on device, well inside the Paid plan's included million a month. The Worker is not billed while it sleeps, and a request has no wall-clock limit while the client stays connected.
- **The spec** says within about 10 seconds of a commit. The home server, which answers at once, meets it as before.
- **Alternative: the namespace object holds the request until a commit.** That is instant, but it keeps the object billed all day. Rejected while exploring.

### D5. The shared suite takes the rest of the server's API tests

- **Moving from `klenba-server/tests`:**
  - from `sync.rs`, the 12 tests of uploads, downloads, quotas, commits with chunks and `wait`;
  - from `end_to_end.rs`, two devices sharing a file.
- **Staying with the home server:** the tests of restarts and trusted proxies, and those of its disk, its bucket settings and moving chunks.
- **`Backend` gains two hooks,** for the tests that share namespaces as shared folders would:
  - `add_namespace(namespace, owner)`;
  - `add_mount(user, namespace, path)`.

  The home server does them in its store. The Worker does them through a test-only route on the instance's Accounts object.
- **"Woken promptly" allows 15 seconds,** not 5: the check every 10 seconds, plus a slow runner.
- **The interrupted-upload test** opens its connection to the backend URL's host and port, and sends the URL's path prefix with its request.

### D6. Tests in workerd beyond the suite

- **Test-only routes on the namespace object:**
  - `__alarm {now}` runs the alarm's work as if at `now`;
  - `__leftover` stores bytes in R2 with no record;
  - `__alarm_time` says when the alarm is set;
  - `__stored` lists the namespace's bytes in R2.
- **The tests:**
  - after an upload, an alarm is set about 25 hours ahead;
  - run 2 days later, it removes an uncommitted chunk (its record and its bytes) and a leftover, and keeps a committed chunk;
  - with no recent upload, it does not set itself again.
- **R2 under `wrangler dev` is wrangler's local simulation:** the tests never touch the real bucket.

### D7. Configuration and CI

- **`wrangler.toml` binds R2 as `CHUNKS`.** The default environment names the bucket change 4 will set. The test environment has a bucket of its own, local under `wrangler dev`.
- **The `worker` job runs the larger suite with no change to the job.** Its time is watched: 14 minutes on run 662, against the runner's 20.

## Risks / Trade-offs

- **[`wrangler dev`'s proxy drops requests under load]** (change 2's risk) → The suite's uploads send multi-megabyte bodies, which made the proxy drop connections on CI before. If the suite fails that way, the harness should run the Worker under Miniflare directly, with no proxy in between, rather than resend more.
- **[A change reaches other devices up to about 10 seconds later than at home]** → Accepted while exploring: nobody needs it faster.
- **[Uploads and the Worker's 128 MB]** → Answered by streaming them (D1). A body held whole, 8 at a time from one client, made workerd stop the instance under test.
- **[Two servers on one bucket]** (for change 4) → The home server's daily sweep deletes bytes its own database does not record, so once the Worker takes uploads it would delete theirs after a day. Change 4 must stop the home server, or at least its sweep, when the Worker goes live.
- **[An alarm that keeps failing]** → Cloudflare stops retrying after a few attempts. The next upload arms it again, and leftovers wait until then, which is harmless.

## Migration Plan

None. Nothing is deployed. The home server's behaviour is unchanged, so it needs no redeploy, though the next one will carry the split `cleanup` and `sweep`.
