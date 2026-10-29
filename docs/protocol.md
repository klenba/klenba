# klenba protocol, version 1

How clients talk to a klenba server. Every endpoint is under `/v1`. Request and
response bodies are JSON, except chunk bodies, which are raw bytes
(`application/octet-stream`). The Rust types live in `crates/klenba-protocol`, and
`crates/klenba-protocol/tests/samples/` has an example of every JSON body. The
owner's routes are at the end, in [Admin](#admin).

The format of what is inside the ciphertexts (key bundles, envelopes, chunk IDs, name
tags, metadata) is in [format.md](format.md).

## Conventions

- **IDs** (user, namespace, entry, device, chunk IDs and name tags) are lowercase hex.
- **Other binary values** (key bundles, encrypted metadata, auth keys, salts) are
  standard base64 with padding.
- **Times** are Unix seconds.
- **Authentication**: every endpoint except those marked *public* needs
  `Authorization: Bearer <device_token>`.
- **Transport**: the server speaks plain HTTP behind a TLS-terminating reverse proxy.
  Clients must use HTTPS, except to `localhost`.

## Errors

Errors have a JSON body `{"error": "<code>", "message": "<text for people>"}`:

| Status | Code | Meaning |
|---|---|---|
| 400 | `malformed` | The request is malformed or breaks a rule |
| 401 | `unauthenticated` | Missing, unknown or revoked device token, or a wrong key |
| 403 | `forbidden` | Disabled user, or a namespace not mounted for the user |
| 404 | `not_found` | |
| 409 | `bundle_conflict` | The key bundle changed since the revision the client based its change on |
| 413 | `too_large` | The body is over the limit |
| 429 | `throttled` | Too many failed attempts; retry after `Retry-After` seconds |
| 500 | `internal` | |
| 503 | `unavailable` | The server cannot use its database just now; try again later |
| 507 | `over_quota` | The upload would exceed the user's quota |

Commit conflicts are not errors: see [Commit](#commit).

## Limits

| Limit | Value |
|---|---|
| Chunk body | 8 MiB + 58 bytes (a maximum-size chunk in its envelope) |
| JSON body | 16 MiB |
| Encrypted metadata per operation | 4 KiB |
| Operations per commit | 1000 |
| Chunks per operation | 100000 |
| IDs per missing-chunk check | 10000 |
| Entries per changes page | 1000 |
| Long-poll timeout | 50 s default, 90 s maximum |

## Accounts

### `GET /v1/health` (public)

`200 {"status": "ok", "version": "8c57aad"}` while the server can reach its database.
`version` is the git commit the server was built from: abbreviated, with `-dirty` when it
was built with uncommitted changes, or `unknown` when built without git. A server on
Cloudflare answers it; the home server, and a Worker deployed before it was added, leave
it out.

### `GET /v1/invites/{code}` (public)

The account an invite is for: `{"username", "user_id", "namespace_id"}`. Unknown,
expired (after 7 days) and used codes all give 404.

### `POST /v1/signup` (public)

`{"invite_code", "bundle", "password_auth_key", "recovery_auth_key", "device_name"}`
creates the account and returns `{"device_id", "device_token"}`.

The client builds the bundle with `klenba_core::keys::create_account`, using the user ID
and namespace ID from the invite. The server checks that the bundle decodes, that its
user ID and namespace key match the invite, and that its Argon2id parameters meet the
format minimum (400 otherwise). A used or expired invite gives 404.

### `POST /v1/prelogin` (public)

`{"username"}` returns `{"salt", "memory_kib", "iterations", "parallelism"}`, which the
client needs to derive the password auth key. For a username with no account, the
response is a stable salt derived from the server secret with the default parameters,
so it does not reveal whether the account exists.

### `POST /v1/login` (public)

`{"username", "password_auth_key", "device_name"}` returns
`{"device_id", "device_token", "bundle", "bundle_rev"}`. A wrong key and an unknown
username both give the same 401. A disabled user gets 403.

### `POST /v1/recover/bundle` (public)

`{"username", "recovery_auth_key"}` returns `{"bundle", "bundle_rev"}`: the key bundle a
device needs to build its password reset, when it has only the recovery key. A wrong
key and an unknown username both give the same 401, and each failure counts toward
[throttling](#throttling). A disabled user gets 403.

### `POST /v1/recover` (public)

`{"username", "recovery_auth_key", "new_bundle", "new_password_auth_key", "device_name"}`
sets a new password using the recovery key and returns `{"device_id", "device_token"}`.
The new bundle may differ from the stored one only in the password slot (400
otherwise). A wrong recovery key gives 401. Other devices stay signed in.

### `GET /v1/account`

`{"username", "user_id", "bundle", "bundle_rev", "usage_bytes", "quota_bytes", "mounts"}`.
`quota_bytes` is null when unlimited. `mounts` is `[{"namespace_id", "path"}]`; in v1 it
is the user's root namespace at `/`.

### `PUT /v1/account/password`

`{"current_password_auth_key", "bundle_rev", "new_bundle", "new_password_auth_key"}`
returns `{"bundle_rev"}`. A wrong current key gives 401. The new bundle may differ only
in the password slot (400 otherwise). A `bundle_rev` that is not current gives 409.

### `PUT /v1/account/recovery-key`

`{"current_password_auth_key", "bundle_rev", "new_bundle", "new_recovery_auth_key"}`
returns `{"bundle_rev"}`. The same rules apply, for the recovery slot.

### `GET /v1/devices`

`{"devices": [{"device_id", "name", "created_at", "last_seen_at", "current"}]}`.

### `DELETE /v1/devices/{device_id}`

Revokes one of the user's devices, including the one making the request (204). Its
token stops working. Another user's device gives 404.

### Throttling

A failed attempt is a wrong password or recovery key at login, recover or
recover/bundle, or a wrong current password when changing the password or recovery key.
Each counts against the client's IP and the username.

- After 10 failures within 15 minutes from one IP, every further attempt from it gets
  429 until the window has passed, even with the right key.
- After 10 failures within 15 minutes for one username, from anywhere, a wrong key for
  it gets 429 instead of 401 until the window has passed. The right key still succeeds,
  so failures from elsewhere never lock out the account's owner.

`Retry-After` gives the seconds until the oldest counted failure leaves the window.

## Chunks

A file's content is uploaded as chunks before the commit that references them.

```text
POST chunks/missing  [ids]      --> the ids not yet stored
PUT  chunks/{id}     envelope   --> for each missing id
POST commit          [ops]      --> ops may now reference those ids
```

### `POST /v1/namespaces/{ns}/chunks/missing`

`{"ids": [...]}` returns `{"missing": [...]}`: the IDs not stored in this namespace,
each once, in the order first asked for. More than 10000 IDs is a 400 `malformed`.
Chunks are never shared between namespaces.

### `PUT /v1/namespaces/{ns}/chunks/{id}`

The body is the chunk's envelope. It must start with a valid version 1 envelope header
(400 otherwise) and be at most 8 MiB + 58 bytes (413). Chunks are write-once: uploading
an ID that is already stored succeeds and changes nothing. An upload that would take
the user over their quota gives 507. Returns 204.

### `GET /v1/namespaces/{ns}/chunks/{id}`

The envelope, exactly as uploaded, or 404. Clients verify it by opening the envelope
and recomputing the chunk ID.

Chunks that no committed revision references are removed 24 hours after upload.
Committed chunks are never removed by this version of the server.

## Sync

### `GET /v1/namespaces/{ns}/changes?since={cursor}&limit={n}`

Returns `{"entries", "cursor", "more"}`. `entries` is the current state of every entry
changed after `cursor`, in the order it changed, including deleted entries:

```json
{"entry_id", "parent_id", "kind", "name_tag", "rev", "deleted",
 "encrypted_metadata", "chunks": [{"id", "len"}]}
```

`kind` is `file` or `dir`. `encrypted_metadata` and `chunks` are empty for deleted
entries. Start with `since=0`; pass the returned `cursor` next time; keep going while
`more` is true. `limit` defaults to, and is capped at, 1000.

### `GET /v1/namespaces/{ns}/revisions?since={cursor}&limit={n}`

Returns `{"revisions", "cursor", "more"}`: every revision saved after `cursor`, in the
order it was saved. Unlike the changes feed, this includes superseded revisions and the
revisions of deleted entries, so a client can show earlier versions and put them back:

```json
{"entry_id", "rev", "seq", "parent_id", "kind", "name_tag", "deleted",
 "encrypted_metadata", "chunks": [{"id", "len"}], "created_at", "device_id"}
```

`seq` is the sequence value of the operation that saved the revision. `created_at` is
when, in Unix seconds, and `device_id` is the device that saved it, or null when the
server does not know. `encrypted_metadata` and `chunks` are empty for the revision that
deleted an entry; the revision before it still has them. Paging works as for the changes
feed: start with `since=0`, pass the returned `cursor` next time, keep going while `more`
is true. `limit` defaults to, and is capped at, 1000.

### Commit

`POST /v1/namespaces/{ns}/commit` with `{"ops": [...]}` applies up to 1000 operations,
in order, in one transaction. Each operation succeeds or fails on its own, and later
operations see the effects of earlier ones. More operations, an operation listing more
than 100000 chunks, or metadata over 4 KiB is a 400 `malformed`, and nothing is applied.

| `op` | Fields | New `rev` |
|---|---|---|
| `create` | `entry_id` (chosen by the client), `parent_id`, `kind`, `name_tag`, `encrypted_metadata`, `chunks` | 1 |
| `update` | `entry_id`, `base_rev`, `kind`, `encrypted_metadata`, `chunks` | `base_rev + 1` |
| `move` | `entry_id`, `base_rev`, `kind`, `parent_id`, `name_tag`, `encrypted_metadata` | `base_rev + 1` |
| `delete` | `entry_id`, `base_rev` | `base_rev + 1` |

The new `rev` is known before committing, so the client encrypts the metadata bound to
it. The root folder's entry ID is all zeros.

The response is `{"results": [...]}`, one per operation:
`{"ok": {"rev", "seq"}}` or `{"conflict": {"code", "current"}}`, where `current` is the
entry's state (or null). Conflict codes:

| Code | Meaning |
|---|---|
| `exists` | `create` used an entry ID already used in this namespace, even by a deleted entry |
| `not_found` | The entry does not exist |
| `deleted` | The entry is deleted |
| `stale` | `base_rev` is not the entry's current revision |
| `parent_missing` | The parent does not exist or is deleted |
| `parent_not_folder` | The parent is a file |
| `name_taken` | Another live entry in the folder has the same name tag |
| `cycle` | A move would put a folder inside itself or its own subtree |
| `not_empty` | A folder being deleted still has live children |
| `kind_changed` | The operation's `kind` differs from the entry's |
| `missing_chunks` | A chunk is not stored in this namespace, or its `len` is wrong |
| `folder_has_chunks` | A folder was given chunks |

Deleting a folder that another device has just added a file to fails with `not_empty`:
the folder survives with the new file ("edit beats delete").

### `POST /v1/wait`

`{"cursors": {"<namespace_id>": <cursor>}, "timeout_s": 50}` returns
`{"changed": [<namespace_id>...]}`: at once, the namespaces already past their cursor;
otherwise as soon as a commit advances one; or an empty list when the timeout passes.
It carries no data; pull the changes feed afterwards. Behind a reverse proxy, keep the
proxy's read timeout above the long-poll timeout.

## Admin

The owner's routes, for a server with no machine to run `klenba-server admin` on: a
server on Cloudflare has them, the home server does not. `klenba admin` uses them. They
need `Authorization: Bearer <admin token>`, the server's `KLENBA_ADMIN_TOKEN`, instead of
a device token: a missing or wrong token is `unauthenticated`. Two groups of routes also
open to a token of their own: `KLENBA_PROVISIONING_TOKEN` for the invite, users and quota
routes, and `KLENBA_DELETION_TOKEN` for the disabled and delete routes. A server with
no token set that could open a route answers `not_found`, as if the route were not there. Samples of every body
are in `tests/samples/` under `admin_*`.

### Users

- `POST /v1/admin/invites`: `{"username": "bob"}` returns
  `{"code": "<32 hex>", "expires_at": <unix>}`, a one-time invite for that username.
  The body may add `"quota_bytes": <n>`: the account is created with that quota, which
  cannot be set before the account exists. Without it, the account has no quota.
- `GET /v1/admin/users` returns `{"users": [...]}`, each with `username`, `disabled`,
  `usage_bytes` (the total of the namespaces the user owns), `quota_bytes` (`null`:
  unlimited) and `devices`.
- `GET /v1/admin/users/{username}/reserved` returns `{"reserved": true}` when the name
  cannot be given out: a user has it, or an invite for it is unused and has not expired.
  That is the rule that refuses an invite for the name. A pending invite's name shows only
  here, not in `users`.
- `PUT /v1/admin/users/{username}/disabled`: `{"disabled": true}` returns 204. A
  disabled user's requests are `forbidden`.
- `PUT /v1/admin/users/{username}/quota`: `{"quota_bytes": <n or null>}` returns 204.
- `DELETE /v1/admin/users/{username}` returns 204 once the user, their devices, their
  invites, the folders they own and all the chunks in them are gone, and the username is
  free. The user must be disabled first, or it is `malformed`; an unknown user is
  `not_found`. It can be sent again after a failure, and cannot be undone.

### Import

Moving a home server's data in, from the file `klenba-server admin export` writes:

- `POST /v1/admin/import/accounts`: `{"secret": "<base64>", "accounts": {...}}`, the
  file's server secret and accounts.
- `POST /v1/admin/import/namespace/{ns}`: the file's rows for one namespace, whose `id`
  must be `{ns}`.

Each returns `"imported"` when it filled an empty object, or `"already_there"` when the
object already held exactly those rows, so an interrupted import can be sent again. An
object holding anything else is `malformed`. `GET /v1/admin/import/report` returns what
the server holds, to compare with the file: counts of `users`, `invites` and `devices`,
and per namespace its `id`, `seq`, `usage_bytes`, `entries`, `revisions` and `chunks`.

### Backups

Backups are sealed with the server's backup key ([format.md](format.md#backups)). Without
the key, these routes are `not_found`.

- `GET /v1/admin/backups` returns `{"backups": [...]}`, newest first, each with `name`
  (the UTC time it was taken, as `20261001T030000Z`), `taken_at` and `size` in bytes.
- `POST /v1/admin/backups` takes one now, and returns `{"name": "<name>"}`.
- `POST /v1/admin/backups/{name}/check` returns what restoring it would do, writing
  nothing: `taken_at`; `holds`, a report as above; `refused`, why it would be refused,
  or `null`; and `already_there`, whether the server already holds exactly that.
- `POST /v1/admin/backups/{name}/restore` restores it into a server that is empty, or
  already holds it, and returns `taken_at`, `backup` and `server`: what the backup holds
  and what the server now reports, to compare. A backup that does not open with the key,
  or a server holding other data, is `malformed`; an unknown name is `not_found`.
