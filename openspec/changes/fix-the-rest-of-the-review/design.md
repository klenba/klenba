# Design

## Context

See `proposal.md` for why. Three things shape how the findings are fixed:

- Two servers share the rules (`klenba-rules`): the home server on SQLite and the Worker on Durable Objects. A rule fixed once is fixed for both, and the shared suites (`klenba-rules`' conformance cases and `klenba-api-conformance`) are run on both.
- The live Worker serves real data, so every format and schema change has to read what is already stored.
- A Durable Object's SQLite takes at most 100 bound parameters, and at most 2 MB in one value.

## Goals / Non-Goals

**Goals:**
- Every finding in the review fixed, or explained in the review if it cannot be.
- Bundles, schemas and data already stored keep working without a migration step by the owner.

**Non-Goals:**
- Incremental scans in the client. Every cycle is still a full rescan; files that did not change are not read, which is what costs most.
- Moving `used_elsewhere` under the namespace lock. While each user has one namespace it cannot race; it is noted for when mounts grow.

## Decisions

**Key bundle version 2: a generation under a MAC.** A version 2 bundle adds a `generation` and a `mac`, a keyed BLAKE3 over the bundle without the MAC, keyed with `HKDF(master, "klenba/v2/bundle/mac")`. Only someone with the master key can make a valid bundle, so the server can neither raise nor lower a generation without being caught. The client remembers the highest generation it has unlocked and refuses a lower one; the servers refuse an update that does not raise it. Version 1 bundles read as generation 0 and are rewritten as version 2 at their next change. Alternative: binding the generation into each wrapped key's associated data. That would have meant re-wrapping every key, and a new envelope context, for the same guarantee.

**Throttling by username only for wrong keys.** The address limit stays hard. The username limit turns a wrong key's 401 into 429, and lets the right key through. The username limit gave up little: a password must already resist about 10⁸ guesses at Argon2 cost (the client's password policy), far more than ten per address per quarter-hour across any botnet. Keeping it hard let anyone lock out any user.

**Batched reads as one JSON parameter.** `chunk_sizes` and the new `revisions_for` send their IDs as one JSON array, read in SQL with `json_each` and `unhex`, a thousand per query. One parameter avoids the Durable Object's 100-parameter limit, and a thousand stays far under its 2 MB value limit. The same SQL runs on both servers. Alternative: `IN (?, ?, …)` in groups of 99, which needs a different group size per backend.

**Schema versions in a table.** Each object records `(schema name, version)` in `schema_versions` and runs each migration after the recorded one, in its constructor, before any await, so the statements and the record are written together. Version 1 of each schema is the existing `CREATE … IF NOT EXISTS` statements, so objects made before versions applies it harmlessly. A table rather than `PRAGMA user_version`, which Durable Objects may not allow. An object whose schema fails answers 503 `unavailable`, a new error code, rather than answering from a half-made database.

**Test routes behind the admin token.** A build with the test routes checks `X-Klenba-Test-Token` against the admin token before routing a test request, and answers 404 otherwise. The harness sends it on every request through a shared HTTP client, which the API suite's backends and the admin command now accept (`Backend::http`, `Client::with_http`, `Admin::connect_with`).

**Uploads read only what is missing.** The scan already ran the chunker over a changed file. A chunk's offset is the sum of the plaintext lengths before it, so the upload reads back only the chunks the server lacks, by offset, and checks each against its ID. A file that changed in a chunk not read is caught by its fingerprint on the next scan. Alternative: keeping the chunks in memory from the scan, which could be gigabytes.

**Blocking work on blocking threads.** Scanning and reading, sealing each chunk to upload, decrypting and writing each downloaded chunk, the backup's copy and seal, all run in `spawn_blocking`. `fetch_in_order` takes a writer returning an owned future, since an async closure borrowing its captures could not be proven `Send`.

**Exit codes by error kind.** 1 to 11, one per `ErrorKind`, with 2 for usage as clap already uses. Documented in `docs/client.md`, and a test keeps the table and the code in step.

## Risks / Trade-offs

- [A client older than this change gets a version 2 bundle] → It refuses it as an unsupported version and says so. The owner installs the new client on every computer before changing a password.
- [`unhex` or `json_each` missing from a SQLite] → Both are in SQLite since 3.41 and 3.9. The home server bundles 3.51, and the Worker tests run the batched case inside workerd.
- [A slow upload outlasting the read timeout] → Five minutes without a byte from the server; a maximum-size chunk then needs about 220 kbit/s.
- [A schema migration that fails on the live Worker] → The object answers 503 and nothing is changed; redeploying the previous Worker brings it back, as version 1 is what both know.

## Migration Plan

Deploy the Worker, then install the client on each computer. Existing bundles, schemas and data need nothing: the Worker records version 1 of each schema on first start, and each bundle becomes version 2 at its next change. Rollback: redeploy the previous Worker. A version 2 bundle written meanwhile stays readable only by the new client.
