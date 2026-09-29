# Proposal

## Why

`klenba-core` defines the format, but nothing stores or serves data yet. The server is the next layer in the dependency order (core, then server, then client sync). It has to exist before a client can sync anything, and its protocol decides how clients detect changes, resolve conflicts and resume uploads. This change builds the server and its protocol, tested end to end over HTTP. The user-facing client comes in `add-client-sync`.

## What Changes

- **Accounts and devices over HTTP**: invite lookup, signup with a client-generated key bundle, prelogin (salt and parameters, with a stable fake salt for unknown usernames), login, password reset with the recovery key, password change (requires the current password's auth key), recovery key regeneration, device tokens and device revocation, and throttling of failed logins. The server stores only hashes of auth keys and device tokens.
- **The namespace sync protocol**:
  - a pull feed returning the current state of every entry changed since a cursor, including deleted entries;
  - a commit endpoint applying create, update, move and delete operations, each checked against the revision it expects;
  - tree rules the server enforces: parents exist and are folders, names are unique per folder by name tag, no cycles, no deleting a folder that still has live children, folders have no chunks;
  - a long-poll endpoint that waits on a map of namespace cursors.
- **Chunk storage**: a "which of these are missing" check, chunk upload and download as raw bytes, content-addressed and write-once per namespace, per-user quotas, and cleanup of chunks that were uploaded but never committed. Committed data is never deleted in this change.
- **Admin CLI**: `klenba-server` subcommands on the host to initialize the server, create invites, list and disable users, and set quotas. There is no admin HTTP API.
- **Server runtime**: a single binary with a TOML config and environment variable overrides, one data directory (SQLite database plus chunk files), serving plain HTTP behind the operator's reverse proxy, and a Dockerfile.
- **Swappable storage**: the database, blob store and change notifications each sit behind a trait. SQLite (WAL), local disk and in-process notifications are implemented now; Postgres, S3 and cross-process notifications can be added later without touching the sync rules.
- **A new `klenba-protocol` crate**: the request and response types shared by server and client, with no I/O.
- **Core change**: entries carry their kind (file or folder) in plaintext, so the server can enforce tree rules. The threat model in `docs/format.md` is updated to say so.

## Capabilities

### New Capabilities
- `accounts`: invites, signup, prelogin, login, password change and reset, recovery key regeneration, devices and tokens, login throttling.
- `namespace-sync`: the changes feed and cursors, commit operations and conflict detection, server-enforced tree rules, and long-poll change notification.
- `chunk-storage`: the missing-chunk check, chunk upload and download, write-once content addressing, quotas, size limits, and cleanup of uncommitted chunks.
- `server-admin`: the admin CLI, server configuration, and the data directory.

### Modified Capabilities
- `entry-naming`: adds a requirement that every entry carries its kind in plaintext alongside its encrypted metadata, and that clients reject an entry whose plaintext kind disagrees with its decrypted metadata.

## Impact

- New crates: `klenba-protocol`, plus the real implementation of `klenba-server`. `klenba-client` stays a skeleton, apart from a small protocol client used by the server's integration tests.
- New dependencies for the server: an async HTTP stack (axum, tokio), sqlx with SQLite, serde and serde_json, and TOML config parsing. `klenba-core` keeps its no-I/O rule.
- `klenba-core`: the shared `Entry` type gains a kind; `docs/format.md` threat model updated.
- Operators run the server behind a TLS-terminating reverse proxy. Clients will refuse non-HTTPS server URLs except `localhost` (enforced in the client change).
- Known risk recorded for the future sharing design: members of a shared namespace could pre-upload garbage under a chunk ID another member will produce, since the server cannot verify keyed IDs. This does not apply in v1, where every namespace has one owner.
