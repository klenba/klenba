# Tasks

## 1. Core

- [x] 1.1 Argon2 ceiling: `Argon2Params::MAXIMUM`, checked by `check()`. Verify a test that parameters above it are refused.
- [x] 1.2 Zeroization:
  - the chunker's gear table and the XOF buffer, with blake3's `zeroize` feature and `Drop for Chunker`;
  - `RecoveryKey::to_words` returns `Zeroizing<String>`;
  - `BackupKey`'s equality is constant-time.

  Verify the existing tests pass.
- [x] 1.3 Metadata decoding checks the entry name with `naming::validate`. New error variants for "no key for namespace" and for an unsupported bundle version. CBOR nesting stops at 16 levels, as `docs/format.md` says. Verify:
  - a decode test with an invalid name;
  - the error-message test;
  - the depth test at exactly 16 and 17 levels.
- [x] 1.4 Key bundle version 2: a generation, and a MAC over the whole bundle with a key derived from the master key. Version 1 stays readable. Change the password, recovery key or recovery to write version 2 with the next generation. The server refuses a bundle update that does not raise the generation. The client remembers the highest generation it has unlocked, and refuses a lower one. Document it in `docs/format.md`, with vectors. Verify:
  - a round trip;
  - a tampered generation, namespace ID or slot fails the MAC;
  - a rolled-back bundle is refused by the client;
  - a lower generation is refused by both servers.
- [x] 1.5 Property tests: random and mutated input to the core decoders and `envelope::open`, plus an RFC 5869 HKDF vector. Verify they run in `cargo test`.

## 2. Protocol and rules

- [x] 2.1 Redacted `Debug` for `Export` and `AccountsImport`. `MAX_MISSING_IDS` and `MAX_CHUNKS_PER_OP`, enforced in the rules and documented in `docs/protocol.md`. Verify API suite cases over both limits.
- [x] 2.2 `missing` deduplicates every duplicate. Usage sums saturate. A `Move` whose revision row is missing is a store error. `BlobName::random` is fallible. `insert_namespace` documents duplicates. Verify a conformance case with non-adjacent duplicates.
- [x] 2.3 `commit(self)` on both transaction traits and every implementor. Verify the workspace builds and all tests pass.
- [x] 2.4 The changes feed reads its page's revisions in one batch (`revisions_for`), and `chunk_sizes` is batched on SQLite and Durable Objects. Verify the conformance suites on both.
- [x] 2.5 Throttling by username refuses only failed attempts. The address stays hard. Update `docs/protocol.md`. Verify:
  - an API suite case: after 10 failures for a username, the right key still signs in, and a wrong one gets 429;
  - the address case unchanged.
- [x] 2.6 The rules' accounts cases the review lists, and prelogin parity with default parameters. Verify both servers.

## 3. Home server

- [x] 3.1 Reqwest errors without URLs in `blob/s3.rs`. Verify a test that a failed request's error holds no `X-Amz-Signature`, and fix the "Connection refused" assertion.
- [x] 3.2 Query errors and `since` out of range answer a JSON 400. Verify tests for both, and for repeated `X-Forwarded-For` headers.
- [x] 3.3 Uploads:
  - checked against the quota before they are stored;
  - `BlobStore::put` takes `Bytes`;
  - backups use a unique temporary file, and copy and seal in `spawn_blocking`.

  Verify the chunk and backup tests.
- [x] 3.4 `main.rs`: separate enums instead of `unreachable!`, and a signal-setup failure as an error. `admin.rs`'s cfg. `disk.rs`'s `map_or`. A `health` subcommand and the Dockerfile's `HEALTHCHECK`. Document both in `docs/server.md`. Verify a test of `health` against a running server.

## 4. Worker

- [x] 4.1 Schema versions with ordered migrations for every object, and 503 after a failed schema. Verify tests that a version is recorded, and that a second apply is a no-op.
- [x] 4.2 A tracing subscriber that forwards to the console. Verify a rule's error line reaches Miniflare's output.
- [x] 4.3 The quota checked by declared length before an upload's R2 put. `int` saturates. Verify an over-quota upload leaves nothing stored.
- [x] 4.4 Test routes require `X-Klenba-Test-Token`, the admin token. The harness parses `ready on <url>` instead of guessing a port. Verify every Worker test passes, and a test route without the token answers 404.

## 5. Client

- [x] 5.1 Timeouts. The device token in `Zeroizing`. Path segments encoded. `recover` reads the key without echo, and clears the screen. The invite code at a prompt when absent. Verify flows tests.
- [x] 5.2 Exit codes by error kind, documented in `docs/client.md`. Signal setup and the planner's last pass as errors, not panics. `klenba stop` reports failures. Verify tests.
- [x] 5.3 A root entry named `.klenba` (in any case or form) is unreadable. `to_row` gets tests with `..`, `a/b` and `.klenba`.
- [x] 5.4 Scanning, chunking, encryption, decryption and writing in `spawn_blocking`. Each upload chunked once. Normalised paths computed once per plan. Progress at a terminal. Verify the sync, crash and daemon tests.

## 6. Record and CI

- [x] 6.1 CI actions pinned by commit, and `tower-http` one version (done before this list).
- [x] 6.2 Note in `docs/review-2026-10-02.md` what was fixed, and what cannot be and why. Push, and verify all four CI jobs pass on the last pushed commit.

## 7. With the owner

- [x] 7.1 Redeploy the Worker, and install the new client. Then check `klenba status`, a sync, and a test route answering 404 without the token. Record here.

  Done 2026-10-02:
  - Worker deployed as version `8425930c-36f6-4367-86e9-b5d3770609c9`, on `api.klenba.app` with the hourly schedule. `/v1/health` answered 200, so the accounts object came up under its recorded schema version.
  - The client was installed and `klenba start` restarted the daemon on it; its first cycle ended idle, synced at 22:23.
  - `klenba sync` answered "Everything is up to date." and exited 0.
  - `/__test/x/__clock`, `/__conformance/...` and `/ns/.../seq` all answered 404.
