# Design

## Context

- **One storage interface for everything.** `Store` and `StoreTx` (`store/mod.rs`) have about fifty methods covering invites, users, devices, mounts, namespaces, entries, revisions, chunks, usage and `server_meta`. Every rule opens a transaction and makes many small calls:
  - `sync::commit` makes several calls for each operation;
  - `chunks::upload` checks quota with `namespace_owner`, `user` and `user_usage`;
  - `require_mounted` reads `mounts` inside each namespace transaction.
- **SQLite serializes every write.** `begin_write(Some(ns))` takes one process-wide mutex and `BEGIN IMMEDIATE`, so the namespace argument is only documentation today.
- **The contract has four guarantees:** writes are serialized, the lock outlives the commit, reads see a snapshot, and sequence values become visible in order. The second one, the lock outliving the commit, is no longer relied on. Since chunk names became unique, cleanup deletes bytes after dropping the lock (`chunks::cleanup`).
- **The `namespaces` table mixes both sides:** `owner_user_id` belongs to accounts, while `seq` and `usage_bytes` belong to the namespace. Entries, revisions and chunks reference it with foreign keys.
- **Blobs:**
  - The bucket layout is `chunks/<ns>/<id>.<suffix>`, and on disk it is `chunks/<ns>/<xx>/<id>.<suffix>`. Both keep each namespace's bytes under its own prefix.
  - `BlobStore::list` lists everything, and the daily sweep checks each blob against `chunk_name`.
- **The `datadir` and `move_chunks` modules** use `has_chunks`, `chunks_after`, `set_every_chunk_name` and `server_meta`. These only make sense for a server with a data directory.
- **Tests:**
  - The conformance suite (`store/conformance.rs`) runs the sync and cleanup rules against each backend.
  - The HTTP-level tests (`tests/*.rs`) and the client's tests drive a real `TestServer`. A few call `admin::*` with `server.state.store`.

## Goals / Non-Goals

**Goals:**

- Every rule belongs to either accounts or one namespace. A namespace call is at most one transaction and never calls accounts, and an accounts call never calls a namespace. Both kinds take and return plain owned data. Step 2 then only has to carry the same calls to Durable Objects.
- A namespace storage interface that a Durable Object's SQLite can implement, with a conformance suite that says when it does.
- No change a client can see, and no change to the database.

**Non-Goals:**

- A trait or enum that dispatches to either SQLite or a Durable Object. Step 2 decides that, once the Worker's constraints are known.
- Per-namespace write concurrency at home. SQLite keeps its single writer.
- Moving the login throttle or the server secret out of the HTTP layer.

## Decisions

### D1. Two pairs of storage traits, split by owner

```text
AccountStore  { begin_read(), begin_write() }               -> AccountTx
NamespaceStore{ begin_read(ns), begin_write(ns) }           -> NamespaceTx (bound to ns)

AccountTx:    ping; invites; users (incl. bundle, disabled, quota); devices (incl. touch);
              mounts; namespace ownership: insert_namespace, namespace_owner,
              owned_namespaces(user), namespaces(); user_summaries (without usage)

NamespaceTx:  entry, revision, live_child_exists, name_tag_taken, next_seq, seq, put_entry,
              insert_revision, changed_entries, revisions_since, chunk_sizes, chunk_name,
              insert_chunk, delete_chunk, unreferenced_chunks, add_usage, usage
```

- **The namespace transaction is bound to its namespace when it begins.** Its methods drop the `namespace` argument, which is the shape of an object that *is* the namespace.
- **`SqliteStore` implements both pairs** over its one pool and writer lock. The SQLite transaction remembers its namespace and passes it into the same queries as today.
- **Alternative: one trait, kept apart by convention.** Rejected: a Durable Object backend would then have to implement methods it cannot answer, and nothing would stop a rule from crossing over.

### D2. Home-only operations become SQLite's own

`has_chunks`, `chunks_after`, `set_every_chunk_name`, `server_meta` and `set_server_meta` leave the traits and become methods of the SQLite transaction. `datadir` and `move_chunks` already work only with `SqliteStore`. The Worker has no data directory, no store check and no `move-chunks`.

### D3. The contract, per pair

- **Namespace:**
  - Writes to one namespace are serialized, each observing the complete effects of those before it.
  - A read sees one snapshot.
  - Sequence values become visible in order.

  The lock outliving the commit is dropped: no rule needs it (see Context), and a Durable Object could not easily provide it.
- **Accounts:** writes are serialized with each other, and a read sees one snapshot.
- **At home,** SQLite's single writer gives more than both contracts need. The module docs of `store/` are rewritten to state the two contracts.

### D4. The `namespaces` table is shared by columns, not moved

- **Accounts owns** `id` and `owner_user_id`, and creates the row at signup.
- **The namespace owns** `seq` and `usage_bytes`. With no row, `seq` and `usage` read as 0. That is also how a new Durable Object will start: empty.
- **At home the row always exists before any namespace call.** A namespace is reached only through a mount, and signup creates the row, the mount and the user together.
- **Alternative: a migration moving `seq` and `usage_bytes` into a namespace-owned table.** Rejected: it's a migration of real data for no behaviour, when the data moves only once, in step 3, straight into Durable Objects.

### D5. The namespace service: coarse calls

A `Namespace` handle holds the store, the namespace ID, the notifier and the blob store. It is the only way the rest of the server touches a namespace:

```text
commit(device, ops, now)            -> Vec<OpResult>     one write tx; then wakes waiters
changes(since, limit)               -> ChangesResponse   one read tx
revisions(since, limit)             -> RevisionsResponse one read tx
missing(ids)                        -> Vec<ChunkId>      one read tx
chunk_name(id)                      -> Option<BlobName>  one read tx
record_chunk(id, size, name, now, quota: Option<QuotaLimit>)
                                    -> Recorded | AlreadyStored | OverQuota   one write tx
cleanup(now)                        -> removed count     one write tx, then deletes bytes
sweep(now)                          -> removed count     lists this namespace's bytes
wait(cursor, timeout)               -> bool              subscribe, read seq, then wait
seq(), usage()                      -> u64               one read tx
```

- **No `UserRow` in the arguments.** The caller has already checked access (D7).
- **The sync rules move under this service unchanged:** the op checks, the tree rules and conflict detection. The commit's limits on operation count and metadata size stay in `commit`.
- **The service deletes bytes itself** in `cleanup` and `sweep`, as the Durable Object will with its R2 binding.
- **A concrete type, not a trait,** because there is one implementation. The project's `Blobs` enum shows the likely form for step 2, but the Worker's constraints decide it (Non-Goals).

### D6. The accounts service

The functions in `accounts.rs` keep their behaviour and move onto `AccountStore`. Changes:

- **`authenticate` also returns the user's mounts,** read in the same transaction.
- **`account` no longer adds up usage** (the HTTP layer does, D9).
- **New calls:**
  - `namespace_quota(ns)` returns the owner's quota and the owner's other namespaces, or nothing when the owner has no quota.
  - `owned_namespaces(user)`.
  - `namespaces()` lists every namespace.
- **`admin::users`** combines the summaries from accounts with each user's usage, taken from their namespaces.
- **Signup still creates everything in one accounts transaction:** the user, the namespace row with its owner, the mount and the device. The namespace side needs nothing at signup.

### D7. The mount check moves to the HTTP layer

- **The request's `AuthDevice` carries the mounts,** and every namespace route checks them before calling the namespace. That covers changes, revisions, commit, missing, upload, download and each namespace named in `/v1/wait`. It still returns 403, and still reveals nothing.
- **Why this is safe:** before, the check ran in the same transaction as the work. Mounts are only ever added, so a mount present at the start of a request is still present at its end.
- **Disabling a user and revoking a device** already take effect at `authenticate`, before any namespace transaction, exactly as today.
- **Shared folders will need more.** Once mounts can be removed, the design there has to accept or close a window of one request.

### D8. Upload and quota

```text
front:      auth + mount check
front:      ns.missing([id]) empty?            -> already stored: 204, nothing written
front:      name = blobs.put(ns, id, bytes)    (outside every lock, as today)
front:      q = accounts.namespace_quota(ns)   (+ usage() of q.others, none today)
namespace:  record_chunk(id, size, name, now, q) under its write lock:
              already recorded       -> AlreadyStored   (front discards its bytes)
              usage + elsewhere + size > quota -> OverQuota (front discards, 507)
              else insert + add_usage -> Recorded
```

- **The quota is the namespace owner's,** as today (`chunks.rs`).
- **It is exact while a user owns one namespace,** which is all signup creates. With several, concurrent uploads to two of the owner's namespaces could together pass the quota by up to one chunk each. The Quotas requirement stays as written, and this note stands for when shared folders arrive.
- **Download:** the front checks the mount, calls `ns.chunk_name(id)`, and reads the bytes itself, as today.

### D9. `/v1/wait`, account usage and housekeeping in the HTTP layer

- **`/v1/wait`:**
  1. Check every namespace is mounted.
  2. Ask each for `seq()`, and return at once those already past their cursor.
  3. Otherwise, call each namespace's `wait` concurrently, bounded by the request's timeout.
  4. When the first reports a change, ask the others for `seq()` and include any that are past too, matching today's "others that changed at the same moment".

  Each namespace's `wait` subscribes before reading its sequence value, so a commit in between is not missed. That is the same guarantee as today, now per namespace. At home all namespaces share the in-process `LocalNotifier`.
- **`GET /v1/account` and `admin users`:** usage is the sum of `usage()` over `owned_namespaces(user)`, as the Quotas requirement defines it.
- **Housekeeping:** the hourly loop in `lib.rs` asks accounts for every namespace and calls `cleanup` on each. Every 24th cleanup it also calls `sweep` on each, and `remove_interrupted` once on the blob store (unfinished disk writes, which belong to no namespace).
  - `BlobStore::list` becomes `list(namespace)`: one directory on disk, the prefix `chunks/<ns>/` in the bucket.
  - Bytes under a namespace that accounts doesn't know are no longer swept. None can exist: bytes are stored only after the mount check, and namespaces are never removed.

### D10. Tests

- **The namespace conformance suite** is the current cases: operations and revisions, conflicts, tree rules, chunk references, racing commits, both feeds, cleanup and cleanup racing a commit. They are rewritten against `NamespaceStore` and the `Namespace` service.
  - It adds `record_chunk` (recorded, already stored, over quota), a namespace with no data reading 0, and serialized writes within one namespace.
  - Each backend supplies a hook that makes a fresh namespace. SQLite's inserts the owner and namespace rows through accounts; a Durable Object's does nothing.
- **An accounts conformance suite** covers invites, users, devices, mounts, ownership and serialized writes. These are the store-level account cases in `sqlite.rs` today, moved.
- **Tests for the HTTP layer** where the existing tests don't already cover it:
  - 403 on each namespace route for an unmounted namespace;
  - `/v1/wait` over two namespaces, woken by either;
  - quota counted against the owner.
- **Unchanged, as the evidence:** the HTTP-level server tests and the client's tests. `admin::*` becomes generic over the new traits, and `SqliteStore` implements both, so their calls with `server.state.store` stay.

## Risks / Trade-offs

- **[A large mechanical diff in `sqlite.rs` and the rules could change behaviour by accident]** → Work in stages that keep the whole suite green: first the traits (SQLite implements both, the old rules unchanged), then the namespace service, then the HTTP layer, then housekeeping. The unchanged HTTP and client tests are the net.
- **[More transactions per request: authenticate, then the namespace call, and accounts again for an upload's quota]** → All in-process at home, each a short read. The chunk transfer dominates every upload. In the Worker these become one Durable Object call each, which the design accepts deliberately.
- **[The split may still not fit Durable Objects in ways only the port shows: `Send` bounds, how calls travel]** → The calls take and return plain data, use one transaction each and never call across. Dispatch is left to step 2. The namespace conformance suite pins down what the port must do.
- **[The quota could be exceeded across several owned namespaces]** → That can't happen until a user can own more than one namespace. Noted in D8.
- **[The mount check outside the transaction]** → Safe while mounts are only added (D7).

## Migration Plan

- **No data migration and no schema change.** The upgrade is a new image and a restart, like any release.
- **Rollback:** the previous image, since the database is untouched.
- **The Worker comes in step 2,** as its own change. It will implement `NamespaceStore` on a Durable Object's SQLite and pass the namespace suite, and implement accounts in the same way.
