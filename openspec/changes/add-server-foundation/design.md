# Design

## Context

See proposal.md for motivation. The system architecture, threat model and key hierarchy are in the archived `define-core-format` design and in `docs/format.md`. `klenba-core` already provides the key bundle encoding, the envelope, chunk IDs, name tags, entry metadata and the shared `Entry`, `Revision` and `ChunkRef` types. `klenba-server` and `klenba-client` are skeletons.

Constraints carried over from earlier decisions:

- The server is zero-knowledge for content and names. It sees opaque IDs, name tags, ciphertext and, after this change, each entry's kind.
- Multi-user, one root namespace per user, mounted at `/`. Namespaces are kept separate from users so sharing can add more namespaces later.
- Single binary, SQLite, local-disk chunks, Docker-friendly. Postgres and S3 must remain possible later without rewriting the sync rules.
- No user-facing client in this change. The server is exercised over real HTTP by its own integration tests.

## Goals / Non-Goals

**Goals:**
- A protocol in which a client can always tell what changed, detect every conflict, and resume an interrupted upload.
- Sync rules written once, independent of the storage backend, and proven by a conformance suite that any backend must pass.
- Nothing committed is ever lost or deleted by the server in this change.

**Non-Goals:**
- Retention and garbage collection of old revisions, restore and trash. These belong to `add-history-restore`. Until then every committed revision is kept.
- The `klenba` CLI, the sync engine, and the signup and recovery UX (`add-client-sync`).
- Postgres, S3, multiple server instances, built-in TLS, an admin web UI, publishing container images.
- Sharing between users.

## Decisions

### D1. Crates

```
  klenba-core      format (unchanged except Entry gains a kind)
  klenba-protocol  NEW: request/response types, error codes, API version. serde, no I/O
  klenba-server    HTTP API, sync rules, storage traits + SQLite/disk backends, admin CLI
  klenba-client    still no CLI; gains an `api` module: a small HTTP client for the
                   protocol, used by the server's integration tests and later by the sync engine
```

Protocol types get their own crate so `klenba-core` stays a pure format library with no serde, and so server and client can't drift apart on the wire format. Alternative considered: putting the types in `klenba-core`. That would pull serde and HTTP concepts into the crate we want an external crypto reviewer to read.

### D2. HTTP API

JSON for control messages; raw `application/octet-stream` for chunk bodies. In JSON, IDs and name tags are lowercase hex (as in `docs/format.md`), and other binary values (envelopes, the key bundle, auth keys) are standard base64. Every path is under `/v1`.

```
  unauthenticated
    GET    /v1/health
    GET    /v1/invites/{code}                     -> username, user_id, namespace_id
    POST   /v1/signup                             -> device_id, device_token
    POST   /v1/prelogin                           -> salt, argon2 params
    POST   /v1/login                              -> device_id, device_token, bundle
    POST   /v1/recover                            -> device_id, device_token

  device token (Authorization: Bearer ...)
    GET    /v1/account                            -> bundle, bundle_rev, usage, quota, mounts
    PUT    /v1/account/password                   (needs current password auth key)
    PUT    /v1/account/recovery-key               (needs current password auth key)
    GET    /v1/devices
    DELETE /v1/devices/{id}                       (any of the user's devices, including this one)
    POST   /v1/namespaces/{ns}/chunks/missing     ids in -> ids not stored out
    PUT    /v1/namespaces/{ns}/chunks/{id}        body: the chunk envelope
    GET    /v1/namespaces/{ns}/chunks/{id}        -> the chunk envelope
    GET    /v1/namespaces/{ns}/changes?since=N    -> entries, cursor, more
    POST   /v1/namespaces/{ns}/commit             ops in -> per-op results out
    POST   /v1/wait                               cursor map in -> changed namespaces out
```

Errors are JSON `{"error": "<code>", "message": "..."}` with a meaningful status: 400 malformed, 401 missing or unknown token, 403 disabled user or someone else's namespace, 404, 409 bundle conflict, 413 too large, 429 throttled (with `Retry-After`), 507 over quota. Commit conflicts are **not** HTTP errors. The commit succeeds and reports a result per operation (D5).

Alternatives considered: CBOR everywhere, which is compact but much harder to debug with `curl` and awkward for a future web client; gRPC, which is heavier and less friendly to reverse proxies.

### D3. Data model

```
  users        (id, username UNIQUE, disabled, quota_bytes NULL, created_at,
                password_verifier, recovery_verifier, bundle, bundle_rev)
  invites      (code_hash, username, user_id, namespace_id, created_at, expires_at, used_at)
  devices      (id, user_id, name, token_hash UNIQUE, created_at, last_seen_at)
  namespaces   (id, owner_user_id, seq, usage_bytes)
  mounts       (user_id, namespace_id, path)                      v1: one row, path "/"
  entries      (namespace_id, entry_id, parent_id, kind, name_tag, rev, deleted, seq)
                 UNIQUE (namespace_id, parent_id, name_tag) WHERE deleted = 0
  revisions    (namespace_id, entry_id, rev, parent_id, kind, name_tag, deleted,
                encrypted_metadata, device_id, created_at)
  revision_chunks (namespace_id, entry_id, rev, position, chunk_id, encrypted_len)
  chunks       (namespace_id, chunk_id, size, created_at, referenced)
```

- `entries` holds each entry's current state; `revisions` holds every revision ever committed, which history will use later.
- The partial unique index makes the database itself refuse two live entries with the same name tag in one folder, as a backstop to the rule check. SQLite and Postgres both support partial indexes.
- `namespaces.usage_bytes` is kept up to date in the same transaction as each chunk insert, so quota checks don't need to sum anything.

### D4. The changes feed: current state since a cursor

Every entry change in a namespace takes the next value of `namespaces.seq` and stores it on the entry row. The feed is `entries WHERE namespace_id = ? AND seq > :since ORDER BY seq LIMIT :limit`, joined with each entry's current revision:

```
  GET /v1/namespaces/{ns}/changes?since=1040&limit=1000
  <-- { entries: [ {entry_id, parent_id, kind, name_tag, rev, deleted,
                    encrypted_metadata, chunks: [{id, len}]} ... ],
        cursor: 1043, more: false }
```

Clients receive each entry's latest state, including tombstones for deleted entries, not the operations that led to it. A client that was offline for a month catches up in one pass with nothing to replay. The page limit defaults to and is capped at 1000. `cursor` is the last `seq` returned, or the namespace's current `seq` when nothing changed.

Correctness depends on one property: a reader never sees `seq` 11 committed before `seq` 10. Writes to a namespace are serialized (D8), so this holds.

Alternative considered: an append-only operation log that clients replay. It's more to store, more to replay, and needs compaction. The state feed gives clients everything they need, and `revisions` keeps the history.

### D5. Commit: operations, rules and results

`POST /v1/namespaces/{ns}/commit` takes up to 1000 operations and applies them **in order within one write transaction**. Each operation succeeds or fails on its own, and a failed operation does not stop the others. Later operations see the effects of earlier ones, so "create a folder, then files in it" works in one batch.

| Op | Fields | New rev |
|---|---|---|
| `create` | entry_id (client-generated), parent_id, kind, name_tag, encrypted_metadata, chunks | 1 |
| `update` | entry_id, base_rev, kind, encrypted_metadata, chunks | base_rev + 1 |
| `move` | entry_id, base_rev, kind, parent_id, name_tag, encrypted_metadata | base_rev + 1 |
| `delete` | entry_id, base_rev | base_rev + 1 (a tombstone) |

The new revision number is always known in advance, so the client can encrypt metadata bound to it (the metadata envelope context includes `rev`) before sending.

`update` and `move` carry the kind the client believes the entry has, even though it can never change. That is what lets the server detect a client whose view has gone wrong, and refuse the change with `kind_changed` instead of silently accepting it.

Rules, each with its own conflict code:

| Rule | Conflict code |
|---|---|
| `create`: the entry ID has never been used in this namespace | `exists` |
| `update`/`move`/`delete`: the entry exists, is live, and `base_rev` is its current rev | `not_found`, `deleted`, `stale` |
| The parent is the root or a live folder | `parent_missing`, `parent_not_folder` |
| No other live entry in the target folder has the name tag | `name_taken` |
| `move` does not put a folder inside itself or its own subtree | `cycle` |
| `delete` of a folder: it has no live children | `not_empty` |
| Folders have no chunks; a file's chunks are all stored in this namespace with matching lengths | `folder_has_chunks`, `missing_chunks` |
| An entry's kind never changes | `kind_changed` |

Results: `{"ok": {"rev", "seq"}}` or `{"conflict": {"code", "current"}}`, where `current` is the entry's current state (or null). With it, the client can resolve the conflict without a round trip.

"No deleting non-empty folders" gives *edit beats delete*: a device deletes a folder bottom-up; if another device has added a file meanwhile, the folder's delete fails with `not_empty`, and the folder survives with the new file.

Alternative considered: all-or-nothing batches. One stale entry would then reject a 10,000-file initial upload, and the client would have to split and retry.

### D6. Chunks and the blob store

```
  client                                          server
    |  POST chunks/missing [ids] --------------->   |  which ids have no row in `chunks`?
    |  <------------------------ [missing ids]      |
    |  PUT chunks/{id}  (envelope)  ------------>   |  1. check size <= 8 MiB + 58, header parses
    |                                               |  2. write temp file, fsync (no lock held)
    |                                               |  3. under the namespace write lock: if no row
    |                                               |     yet, check quota, rename into place,
    |                                               |     fsync dir, insert row, add usage
    |  POST commit [ops referencing ids] ------->   |  rows must exist (D5)
```

- **Write-once.** A `PUT` for an ID that already has a row is accepted and ignored. Nothing ever overwrites a stored chunk.
- **Layout:** `data/chunks/<namespace hex>/<first 2 hex of id>/<id hex>`.
- **Uncommitted chunks** (no revision references them) older than 24 hours are removed by a periodic task. It runs under the same namespace write lock as uploads and commits, so it can't race a commit that is about to reference the chunk, or an upload re-adding it.
- **Quota:** checked when a chunk is stored (507 when exceeded). Unset means unlimited.
- **Download** returns the envelope as stored. The client verifies it (the envelope's integrity check plus recomputing the chunk ID).
- `BlobStore` is a trait: `put`, `get`, `delete`. The local-disk implementation now; S3 later.

### D7. Long-poll change notification

```
  POST /v1/wait  { "cursors": { "<ns>": 1043 }, "timeout_s": 50 }
  <-- { "changed": ["<ns>"] }       immediately, if any namespace is past its cursor
  <-- { "changed": [] }             after the timeout otherwise
```

- Every namespace in the map must be mounted for the user.
- The default timeout is 50 s, capped at 90 s. That stays under nginx's default 60 s proxy read timeout.
- Commits publish `(namespace, seq)` to a `Notifier` trait. The in-process implementation uses a `tokio::sync::watch` channel per namespace; a Postgres `LISTEN`/`NOTIFY` implementation can replace it when there is more than one server process.
- The notification carries no data. The client then pulls with its cursor.

Alternatives considered: server-sent events (buffering proxies can break them) and WebSockets (need proxy upgrade configuration, and only add two-way messaging, which this doesn't need).

### D8. Storage behind a trait, with the rules written once

```
            commit rules, changes feed, accounts   (shared, backend-agnostic)
                          |  uses
                          v
    trait Store     begin_read(), begin_write(namespace) ...
    trait StoreTx   entry(), live_child_exists(), name_tag_taken(), ancestors(),
                    insert_revision(), next_seq(), chunks_present(), add_usage(),
                    user_by_username(), insert_device(), ...  commit()
                          ^                                 ^
                    SqliteStore (now)                PostgresStore (later)
```

- The trait answers small, dialect-neutral questions; every rule in D5 lives above it, once.
- **The contract:** write transactions on the same namespace are serialized, and a read sees a consistent snapshot. SQLite satisfies it with a single writer and `BEGIN IMMEDIATE`. A Postgres backend must take a per-namespace advisory lock (`pg_advisory_xact_lock`) in `begin_write`.
- **Conformance suite:** a set of tests written once, generic over the trait, covering every D5 rule, paging of the feed, and two commits racing on one namespace. It runs against `SqliteStore` now. A future backend is done when it passes the same suite.
- **sqlx with runtime-checked queries** and embedded migrations per backend (`migrations/sqlite` now). The compile-time checked macros would need a live database or a committed query cache at build time. The conformance suite covers the queries instead.

Alternatives considered: one generic SQL layer (sqlx's `Any` driver), which forces the lowest common denominator and hides locking differences; a large domain trait (`Store::commit(ops)`), which would duplicate the hardest rules in every backend.

### D9. Accounts, devices and authentication

- **Invites** are created by the admin CLI for a username. They reserve a user ID and a namespace ID, are shown once, stored hashed, single-use, and expire after 7 days.
- **Signup:** the client fetches the invite, runs `create_account` with the reserved IDs, and sends the bundle and both auth keys. The server decodes the bundle with `klenba-core`, checks that its user ID and namespace match the invite and that its Argon2 parameters meet the minimum, and creates the user, namespace, mount and first device.
- **Verifiers:** the server stores SHA-256 of each auth key and compares in constant time. The auth keys are 256-bit outputs of Argon2id or HKDF, so a slow hash on the server would add nothing.
- **Prelogin** returns the salt and parameters from the stored bundle. For unknown usernames it returns a stable fake salt, `HMAC-SHA256(server secret, username)` truncated to 16 bytes, with default parameters, so prelogin doesn't reveal which accounts exist.
- **Login** returns a new device token and the bundle. Disabled users get 403.
- **Device tokens** are 32 random bytes, sent as `Bearer`, stored as SHA-256. `last_seen_at` is updated at most once a minute per device.
- **Password change and recovery-key regeneration** require the current password's auth key, not only a device token, so a stolen device can't lock the owner out. The new bundle must differ from the stored one only in the slot being changed (checked field by field), and must carry the expected `bundle_rev` (409 otherwise). This stops two devices from overwriting each other's changes.
- **Recover** checks the recovery verifier, applies a password-slot-only bundle change, and issues a device token. Existing devices are kept; the user can revoke them.
- **Throttling:** after 10 failed auth attempts in 15 minutes, per username and per client IP, further attempts get 429 until the window passes. The counters are in memory (per process, reset on restart). The client IP comes from the socket, or from `X-Forwarded-For` only when the request comes from a configured trusted proxy.
- **Server secret:** 32 random bytes created by `klenba-server init`, stored in the data directory with mode 0600.

### D10. Admin CLI, configuration and deployment

```
  klenba-server init                         create data dir, database, server secret
  klenba-server serve                        run the HTTP server
  klenba-server admin invite <username>      print a one-time invite code
  klenba-server admin users                  usernames, status, usage/quota, device count
  klenba-server admin disable|enable <user>
  klenba-server admin quota <user> <size|unlimited>
```

- Admin commands use the same `Store` as the server. They can run while it is serving, since SQLite in WAL mode allows it, and changes such as disabling a user apply from the next request.
- **Config:** `klenba.toml` (listen address, default `127.0.0.1:8080`; data directory; trusted proxies), with `KLENBA_*` environment variables overriding it.
- **TLS** is terminated by the operator's reverse proxy. The server speaks plain HTTP.
- **Dockerfile:** multi-stage build on `rust:1.98.1`, a slim runtime image, a non-root user, `/data` as a volume, listening on `0.0.0.0:8080` inside the container.
- **Request limits:** chunk bodies up to 8 MiB + 58 bytes, JSON bodies up to 16 MiB, encrypted metadata up to 4 KiB, 1000 operations per commit.

### D11. Entry kind in plaintext (core change)

`klenba_core::types::Entry` and `Revision` carry `kind: EntryKind`, so the server can enforce "children only under folders" and "folders have no chunks". Clients must reject an entry whose plaintext kind differs from the kind in its decrypted metadata; `klenba-core` provides that check. `docs/format.md` adds to the threat model that the server can see which entries are folders. Tree shape already revealed that for any folder with children; the new information is only whether an empty entry is a folder or a file.

## Risks / Trade-offs

- [SQLite's single writer limits throughput] → Fine for households and small teams; the storage traits and conformance suite keep Postgres a contained change.
- [A new backend breaks the serialization contract] → The contract is written into the trait docs, and the conformance suite includes racing commits.
- [Long-poll cut off by a proxy's read timeout] → 50 s default under nginx's 60 s; clients simply reconnect; documented for operators.
- [Crash between writing a chunk file and inserting its row] → temp file, fsync, rename; the row is inserted only after the file is durable. A crash leaves at most a stray file, never a row without a file. Stray files are harmless and can be swept later.
- [Throttling state is per process and lost on restart] → Acceptable for one instance; noted as another piece to move into the database or Postgres for multi-instance deployments.
- [A malicious or buggy client corrupts its own tree] → The tree rules and the unique index keep it structurally valid. Content integrity is protected by the envelope and chunk ID checks on the client. A client can only affect namespaces mounted for its user.
- [Future sharing: a member pre-uploads garbage under a chunk ID another member will produce] → Not possible in v1 (one owner per namespace); recorded for the sharing design.
- [Everything committed is kept forever until history lands] → Deliberate: it's the safe default while the sync engine is new. Disk use grows until `add-history-restore` adds retention.

## Migration Plan

Greenfield. Database migrations are embedded in the binary and run by `init` and at `serve` start. From the first release, schema changes are forward-only migrations. The API is versioned under `/v1`; incompatible changes go under `/v2` while `/v1` keeps working.

## Open Questions

- Exact crate versions (axum, sqlx, tokio) are chosen at implementation time.
- Whether a startup check should report `revision_chunks` rows whose chunk files are missing. It would be useful for operators, and it changes no protocol behavior.
