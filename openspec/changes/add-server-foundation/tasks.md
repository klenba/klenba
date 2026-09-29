# Tasks

## 1. Workspace and dependencies

- [ ] 1.1 Create the `klenba-protocol` crate (serde, depends on `klenba-core`, no I/O) and add it to the workspace; verify `cargo build --workspace` succeeds
- [ ] 1.2 Add the server's dependencies (axum, tokio, sqlx with SQLite and the tokio runtime, serde_json, toml, tracing) and the client's HTTP client (reqwest with rustls); verify `cargo build --workspace` succeeds and `cargo deny check` passes, reviewing any newly required license before allowing it in `deny.toml`

## 2. Core: entry kind in plaintext

- [ ] 2.1 Add `kind: EntryKind` to `Entry` and `Revision` in `klenba-core` types and update existing tests and the skeleton crates; verify `cargo test --workspace` passes
- [ ] 2.2 Add a core function that decrypts an entry's metadata and rejects it with an integrity error when the plaintext kind differs from the metadata kind; verify tests for the consistent and mismatched scenarios in the entry-naming spec
- [ ] 2.3 Update the threat model in `docs/format.md` to say the server can see which entries are folders; verify with a new `format_doc` test asserting the statement is present

## 3. Protocol types

- [ ] 3.1 Define request and response types for every endpoint in design D2, with IDs and name tags as lowercase hex and other binary values as standard base64; verify JSON round-trip tests against committed sample JSON for each endpoint
- [ ] 3.2 Define the error codes and commit conflict codes (`exists`, `not_found`, `deleted`, `stale`, `parent_missing`, `parent_not_folder`, `name_taken`, `cycle`, `not_empty`, `kind_changed`, `missing_chunks`, `folder_has_chunks`) with stable string forms; verify serialization tests for every code
- [ ] 3.3 Write `docs/protocol.md` describing every endpoint, its request and response, status codes and conflict codes; verify with a test that every error code and conflict code in the protocol crate appears in the document

## 4. Storage layer

- [ ] 4.1 Define the `Store` and `StoreTx` traits, documenting the contract that write transactions on one namespace are serialized and reads see a consistent snapshot; verify the crate builds and the contract appears in the rustdoc
- [ ] 4.2 Write the SQLite migrations for the design D3 tables, including the partial unique index on live name tags; verify a test that migrates a fresh database and that the index rejects two live entries with one name tag in one folder
- [ ] 4.3 Implement `SqliteStore` (WAL mode, `BEGIN IMMEDIATE` for writes) for every `StoreTx` primitive; verify unit tests for each primitive
- [ ] 4.4 Create the conformance test harness, written once as tests generic over `Store` and run against `SqliteStore`; verify it runs under `cargo test` with an initial smoke test
- [ ] 4.5 Implement the `BlobStore` trait and the local-disk backend (layout `chunks/<ns>/<ab>/<id>`, temp file, fsync, rename, directory fsync); verify tests for round trip, write-once, delete, and that no partially written file is ever visible under its final name
- [ ] 4.6 Implement the `Notifier` trait and the in-process backend (a `tokio::sync::watch` per namespace); verify tests that a publish wakes a waiter and that a publish just before a wait is not missed

## 5. Server runtime and test harness

- [ ] 5.1 Implement configuration loading from `klenba.toml` with `KLENBA_*` environment overrides and startup errors naming the invalid setting; verify tests for defaults, an override, and an invalid listen address
- [ ] 5.2 Implement `klenba-server init` (data directory, migrations, owner-only 32-byte server secret, safe to re-run) and `klenba-server serve` (migrations, listen, error when not initialized); verify tests for fresh init, re-run, and serving an uninitialized directory
- [ ] 5.3 Build the axum application with `GET /v1/health`, JSON error responses with the design D2 status codes, request body limits (16 MiB JSON, 8 MiB + 58 bytes for chunks) and request tracing; verify tests for health, an oversized body (413) and an unknown route
- [ ] 5.4 Add the `api` module to `klenba-client` (a protocol client over reqwest) and a test harness that starts the server on a random local port with a temporary data directory; verify a health check over real HTTP

## 6. Accounts

- [ ] 6.1 Implement `klenba-server admin invite <username>` (username rules, reserved IDs, 7-day expiry, hashed single-use code) and `GET /v1/invites/{code}`; verify tests for a valid invite, expired and used invites (404), an invalid username and a taken username
- [ ] 6.2 Implement `POST /v1/signup` with bundle validation against the invite and the Argon2 minimum, creating the user, root namespace, mount and first device; verify tests for success, a mismatched bundle, weak parameters, a reused invite, and that the database holds only hashes of auth keys, tokens and invite codes
- [ ] 6.3 Implement `POST /v1/prelogin` (stored salt, or the stable fake salt from the server secret) and `POST /v1/login`; verify tests for known and unknown users, identical 401s for a wrong key and an unknown user, and 403 for a disabled user
- [ ] 6.4 Implement device-token authentication (401 and 403 cases), `GET /v1/devices` and `DELETE /v1/devices/{id}`; verify tests for a missing token, a revoked token, revoking one's own device, and 404 when revoking another user's device
- [ ] 6.5 Implement `GET /v1/account`, `PUT /v1/account/password` and `PUT /v1/account/recovery-key` (current password auth key required, slot-only bundle changes, `bundle_rev` check); verify tests for success, a wrong current key (401), a bundle changing another slot (400) and a stale `bundle_rev` (409)
- [ ] 6.6 Implement `POST /v1/recover`; verify tests that recovery sets a new password while other devices stay signed in, and that a wrong recovery key gets 401
- [ ] 6.7 Implement failed-attempt throttling per username and per client IP (10 in 15 minutes, 429 with `Retry-After`), with `X-Forwarded-For` honored only from trusted proxies; verify tests for the 11th attempt, window expiry with an injected clock, and a forged header from an untrusted address

## 7. Chunks

- [ ] 7.1 Implement `POST .../chunks/missing`, `PUT .../chunks/{id}` (size limit, envelope header check, write-once, file moved into place and row inserted under the namespace write lock, quota check with 507) and `GET .../chunks/{id}`; verify HTTP tests for resume, cross-namespace missing, oversized and invalid bodies, re-upload with different bytes, an interrupted upload, quota rejection, usage reporting, and 403 for another user's namespace
- [ ] 7.2 Implement the periodic cleanup of uncommitted chunks older than 24 hours under the namespace write lock, subtracting usage; verify tests with an injected clock for an abandoned chunk, a committed chunk being kept, and cleanup racing a commit (conformance suite)

## 8. Namespace sync

- [ ] 8.1 Implement the commit engine above `StoreTx`: the four operations, revision numbering, per-operation results, sequence assignment, and the `exists`, `not_found`, `deleted` and `stale` conflicts; verify conformance tests for each
- [ ] 8.2 Implement the tree rules and chunk-reference rules (`parent_missing`, `parent_not_folder`, `name_taken`, `cycle`, `not_empty`, `kind_changed`, `missing_chunks`, `folder_has_chunks`); verify conformance tests for each, including edit-beats-delete and many commits racing on one namespace where exactly one wins
- [ ] 8.3 Implement the changes feed with cursors, paging (limit capped at 1000) and tombstones; verify conformance tests for a 2500-entry first sync, an entry updated five times returned once, deletions, and an unchanged namespace
- [ ] 8.4 Expose `POST .../commit` (1000-operation and 4 KiB metadata limits, 400 beyond them) and `GET .../changes` over HTTP, publishing to the notifier after each commit; verify HTTP tests including 403 for another user's namespace and that a superseded revision's chunks remain downloadable
- [ ] 8.5 Implement `POST /v1/wait` with a cursor map, 50-second default and 90-second cap, and access checks; verify HTTP tests for an immediate return, being woken by another device's commit, and an empty result on timeout (using a short timeout)

## 9. Admin

- [ ] 9.1 Implement `klenba-server admin users`, `disable`, `enable` and `quota` using the shared `Store`, working while the server runs; verify tests that disabling a user makes their next request 403 without a restart and that a new quota applies to the next upload

## 10. Deployment and documentation

- [ ] 10.1 Add a Dockerfile (multi-stage build on `rust:1.98.1`, slim runtime, non-root user, `/data` volume, port 8080); verify by building the image, running `init` and `serve` in it with a volume, getting 200 from health, and confirming the process is not root
- [ ] 10.2 Write `docs/server.md` for operators: installing, configuration, running behind Caddy or nginx (with a proxy read timeout above 50 seconds), trusted proxies, and the admin commands; verify each documented command by running it against a test data directory
- [ ] 10.3 Add a CI job that builds the Docker image without publishing it; verify a pushed commit shows a green run on the forge

## 11. Integration

- [ ] 11.1 Add an end-to-end test over real HTTP using `klenba-core` and the `api` client: invite, signup, upload and commit a multi-chunk file, log in on a second device, pull and decrypt it, wake a waiting device with a commit, make two devices conflict and resolve it, then revoke a device; verify it passes under `cargo test --workspace`
