# Proposal

## Why

The server is moving to Cloudflare in four changes:
1. the namespace object (done);
2. accounts and the API's front door (done);
3. chunks in R2, cleanup alarms and waiting;
4. the move itself.

This is the third, and the last before the move. The Worker answers every JSON route, but a client cannot yet upload or download a file's contents, nothing removes chunks that were never committed, and `wait` is not served, so devices would only hear of each other's changes at their 10-minute safety sync. With this change the Worker serves the whole API the clients use.

## What Changes

- **Chunk upload and download on the Worker,** in the R2 bucket the home server already uses and under the same keys, `chunks/<namespace>/<chunk id>.<suffix>`.
  - An upload stores the bytes under a new name, then has the namespace object record them against the owner's quota. Bytes that turn out not to be needed (already stored, over quota, or an error) are deleted again, as on the home server.
  - A download asks the namespace object for the chunk's name, and streams the bytes from R2.
  - Because the keys are the same, change 4 copies no chunks.
- **`wait` on the Worker.** The Worker holds the client's request, and checks each namespace's sequence value at the start and then every 10 seconds, until one has moved or the timeout passes. A change reaches the other devices within about 10 seconds, rather than at once. Nobody needs it faster, and it keeps the cost of a client that waits all day to a few thousand cheap requests.
- **Cleanup and the sweep without a server loop.** Each namespace object sets its own alarm, and from it removes chunks never committed after a day, then leftover bytes no chunk records.
- **`klenba-rules`:** `cleanup` and `sweep` each split into a step that only touches the database, and a step that deletes or lists bytes. A Durable Object runs the database step as one call, since the call may not wait, and does the bytes step outside it. The home server runs the same steps in the same order, so its behaviour does not change.
- **The shared API suite** gains the home server's chunk, quota and `wait` tests, and its end-to-end test. Test builds of the Worker gain a route to add a namespace or a mount, which some of them need.
- **The spec:** `wait` answers within about 10 seconds of a commit, not "as soon as". The home server still answers at once.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `namespace-sync`: change notification answers within about 10 seconds of a commit, rather than as soon as the commit lands.

## Impact

- `crates/klenba-rules`: the namespace's `cleanup` and `sweep`, each split in two.
- `crates/klenba-server`: its hourly cleanup and daily sweep use the split steps. The chunk, quota, `wait` and end-to-end tests move into the shared suite.
- `crates/klenba-worker`:
  - chunk upload and download, and `wait`, at the front door;
  - R2 access;
  - the namespace object's alarm;
  - an Accounts call for the owner's quota;
  - the test route for namespaces and mounts;
  - `wrangler.toml`'s R2 binding.
- `crates/klenba-api-conformance`: about 13 more cases, and a `Backend` hook for namespaces and mounts.
- Not deployed, and nothing changes for the home server's behaviour or the clients.
