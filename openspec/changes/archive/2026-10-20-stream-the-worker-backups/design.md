# Design

## Context

How a backup is taken today (`crates/klenba-worker/src/backup.rs`, `take`):
1. The Accounts object answers its rows in one call.
2. Each namespace object answers its rows in one call: `/ns/<id>/export` runs `DoTx::export_rows` inside `call::in_call`. That is one `storage.transaction()`, and it is bounded by the 30-second `blockConcurrencyWhile` limit. `export_rows` runs one `chunks_of` query per revision.
3. The Worker parses every answer, serializes the whole `Export` to JSON, seals it with `format::seal` (version 2, one AEAD over everything), and `put`s it in R2.

A restore mirrors this. `open` reads the whole object, decrypts it, and parses one `Export`. Each namespace is then imported in one call, `import_namespace`, whose dry run and "already there" test read `export_rows` too. `front::import_report` counts by calling `export_rows`.

Facts the design relies on, checked in the code:
- **Only one place writes entries.** A commit's op writes its entry, then a revision with the same fields and the same `seq` (`klenba-rules/src/namespace/commit.rs:220-223`). So an entry's row is always its latest revision.
- **Revisions are never updated or deleted,** and `revision_chunks` rows are never deleted.
- **`seq` grows by exactly one per revision** (`next_seq`), and `revisions_seq` is unique.
- **A chunk's `referenced` flag** is set when a revision that uses it is inserted, and is never cleared. Cleanup deletes only unreferenced chunks (`klenba-rules/src/namespace/chunks.rs:136-150`).
- **Usage** is the sum of the stored chunks' sizes: `record_chunk` adds a chunk's size, and cleanup subtracts what it frees.

Cloudflare's limits (docs, 2026-10-19):

| Limit | Value |
|---|---|
| Isolate memory | 128 MB |
| `blockConcurrencyWhile` / transaction | 30 s |
| CPU for an hourly cron | 15 min |
| CPU for an HTTP request | 30 s by default (`limits.cpu_ms`, up to 5 min) |
| Subrequests per invocation | 10,000 |
| R2 multipart parts | at least 5 MiB, all the same size except the last, at most 10,000 |

The owner's data: about 242,000 entries in one namespace. At an estimated 650 bytes of JSON per revision, that is roughly 200 MB of revisions.

## Goals / Non-Goals

**Goals:**
- The Worker and each object hold a bounded amount at any time: a page, a segment and a part, whatever the data's size.
- No call holds a namespace object for long.
- The backup's content model stays the export's rows (`klenba_protocol::export`), so the restore keeps the same checks.

**Non-Goals:**
- Making a home server's backups streamed. Version 1 is untouched.
- Bounding the changes feed by bytes (review finding 3). That is a separate change.
- Taking a backup in one hourly run when it would need more than the cron's 15 minutes. At today's size it needs about a minute (Risks).
- Converting the two version 2 backups. They age out as the newest 7 replace them.

## Decisions

### D1. A namespace is copied as of its sequence value

- **The snapshot.** The first call, `backup_start`, answers in one call the namespace's `seq` S and what the backup will hold as of S:
  - `entries`: the entries count;
  - `revisions`: the revisions count;
  - `chunks`: the count of chunks with `referenced = 1`;
  - `usage_bytes`: the sum of their sizes.

  Every revision existing at that moment has `seq ≤ S`. So these are exact.
- **The copy.** The revisions with `seq ≤ S` never change, nor do the chunk records they use. So the copy can be read in many later calls while commits carry on, and the pages still add up to the namespace as it was at S.
- **Entries are not copied.** The restore rebuilds them, since each entry is its latest revision (Context).
- *Instead:*
  - a copy in one long call. That is what fails today.
  - copying `entries` page by page. They change in place, so pages read at different times would not agree.

### D2. Pages: revisions by sequence range, with the chunk records they use

- **The call.** `backup_page(after, upto = S)` answers the revisions with `after < seq ≤ hi`, in `seq` order, each with its chunk list. With them come the chunk records (`chunk_id, size, created_at, blob_name`) that those revisions use, each once per page. They are counted as referenced.
- **Where a page ends.** `hi` is the highest `seq` that keeps the page within two limits, always taking at least one revision:
  - 2,000 revisions;
  - 50,000 chunk references, counted per revision from `revision_chunks`' primary key before any rows are read.

  One revision holds at most 100,000 chunks (`MAX_CHUNKS_PER_OP`). So a page is at most about 12 MB of JSON, and usually about 1.3 MB.
- **The page's end comes back in a response header,** `X-Klenba-Page-End`. The Worker seals the page's JSON as it arrived, without parsing it, and asks for the next page from there.
- **Leftover uploads are not copied.** Only chunks a revision uses are in a page. A restored namespace then holds no records whose bytes cleanup may already have deleted (review finding 6b).
- *Instead:*
  - paging the `chunks` table by `rowid`. Rowids are not stable across a `VACUUM`, and a second paging dimension is more to get wrong.
  - parsing each page in the Worker to find its end. That would cost the CPU and memory this change is meant to save.

### D3. Backup format version 3: a sealed stream

In `klenba_core::backup::format`, after the STREAM construction (Hoang, Reyhanitabar, Rogaway, Vizár):

```text
object  = magic "KLBACKUP" (8) | version (1) = 3 | nonce prefix (16) | segment ...
segment = length (4, big-endian, of sealed) | last (1: 0 or 1) | sealed
sealed  = XChaCha20-Poly1305(backup key, nonce = prefix | index (8, big-endian), AAD, plain)
AAD     = magic | version | index (8, big-endian) | last (1) | name
plain   = taken_at (8) | contents, for segment 0; contents, for every later one
```

- **Each segment is bound to its position and to whether it is the last.**
  - A removed, repeated or moved segment fails authentication at its index.
  - A backup cut short has no segment marked last.
  - Bytes after the last segment are refused.
  - A renamed backup fails, as before, because the name is in every AAD.
- **The prefix is random per backup.** With 128 random bits, and at most one backup a day under one key, nonces do not repeat.
- **Bounds on a segment.** At most 16 MiB of sealed bytes. The opener refuses a larger length before allocating, so a corrupt length cannot exhaust memory.
- **The API is incremental and pure,** so it is tested natively:
  - `Sealer::new(key, name, version, taken_at)` gives the header;
  - `Sealer::segment(contents)` and `Sealer::finish(contents)` give segments;
  - `Opener::new(key, name, version, header)` reads the header;
  - `Opener::next(buffer)` gives `Some((consumed, contents, last))`, or `None` until the buffer holds a whole segment;
  - `Opener::finished()` is checked at the end of the object.
- **Readers stay strict per version.** Version 3's opener refuses versions 1 and 2, and their opener refuses version 3.
- *Instead:* one AEAD per R2 part. Parts are a storage detail with their own size rule, and a segment boundary would then depend on it.

### D4. What a version 3 backup's segments hold

Each segment's contents start with a kind byte:

| Kind | Where | Payload |
|---|---|---|
| `M` | segment 0 only | the manifest, JSON (below) |
| `P` | any later segment | the namespace ID (16 bytes), then a page as `backup_page` answered it, JSON |
| `E` | the last segment | nothing |

- **The manifest:** `version` (the export's version), `exported_at`, `secret`, `accounts` (the move's `AccountsExport`), and `namespaces`. Each entry in `namespaces` is a `NamespaceReport` from `backup_start`: id, seq, usage and the three counts. So the manifest alone says what the backup holds.
- **Order.** The pages of each namespace come together, in `seq` order, in the manifest's order.
- **The types** are in `klenba_protocol::export`, beside the move's: `BackupManifest` and `BackupPage { revisions, chunks }`.

### D5. Storing: an R2 multipart upload in 8 MiB parts

- **Writing.** The Worker appends each segment to a buffer. Whenever the buffer holds 8 MiB, it uploads exactly 8 MiB as the next part. At the end it uploads what is left as the last part, and completes the upload. Every part but the last is then the same size, as R2 requires.
  - At most 10,000 parts, so about 80 GiB.
  - The Worker holds at most one part, one segment and one page.
- **On any failure,** the upload is aborted, so a failed backup stores nothing. If the isolate dies, R2 aborts the incomplete upload after 7 days. An incomplete upload is not an object, so listing and pruning never see it.
- **The order of a backup** (`take`, the hourly check and `klenba admin backup`):
  1. Export the accounts.
  2. `backup_start` on each namespace.
  3. Write the manifest.
  4. Write each namespace's pages.
  5. Write `E`.
  6. Complete the upload.
  7. Prune.
- **Logging.** The hourly check logs `backed up as <name> (<size>)`. A failure is logged as today.

### D6. Restoring page by page, resumable, accounts last

- **Opening.**
  - The Worker reads the object's first bytes with a ranged get.
  - Version 2 goes the existing way: the object is read whole, opened and imported whole. Version 2 backups were small.
  - Version 3 is read in 8 MiB ranges through the `Opener`.
- **The dry run, before any write:**
  - the accounts, as today (`import_accounts` with `dry_run`);
  - each namespace, `restore_status(report)`, answering one of three:
    - *to restore*: `state.seq` is 0. The namespace is empty, or a restore of it stopped before finishing. No commit can leave `seq` at 0 with rows, since every revision takes the next `seq`;
    - *already there*: `seq`, entries and revisions equal the report's. Chunk records are not compared, so leftover uploads do not count;
    - *refused*: anything else. It holds other data.

  Any refusal refuses the restore, changing nothing.
- **No marker records which backup a half-restored namespace came from.** None is needed:
  - A revision never changes, so the same `(entry, rev)` is the same row in every backup of that namespace.
  - A restore over the remains of an *older* backup's interrupted restore adds the newer revisions, and ends exactly as the newer backup.
  - One over a *newer* backup's remains ends with more revisions than the report, and `restore_finish` refuses it.

  Recording a marker would need a schema migration, and with it an older Worker refuses the object, which would break a rollback (Risks).
- **Loading each page:** `restore_page(page)` in one call, for each `P` segment of a namespace to restore. A page for a namespace whose `seq` is not 0 is refused.
  - Inserts are idempotent:
    - chunk records with `INSERT OR IGNORE`, `referenced = 1`;
    - revisions and their chunk lists with `INSERT OR IGNORE`;
    - each revision's entry upserted only where its `seq` is higher than the entry's.

    A page loaded twice therefore changes nothing. Replaying in `seq` order passes through the same states the namespace did, so the live-name unique index holds throughout.
  - `state.seq` stays 0 until the namespace is finished.
- **After the `E` segment:** `restore_finish(report)` on each namespace.
  - It checks that the entries, revisions and chunks counts equal the report's.
  - It sets `seq`, and sets usage to the sum of the restored chunks' sizes.

  If the counts differ, it refuses without finishing, saying the namespace does not hold what the backup does. The pages did not all arrive, or other data was there.
- **Then the accounts are imported, last.** Until then, no device token is known, so no device can reach a half-restored namespace. A restore that stopped part way is run again: every step is idempotent, and pages already loaded change nothing.
- **Pages are loaded as they are authenticated.** A backup cut short is found at its end. That leaves namespaces with `seq` 0, and the accounts not imported: refused, never wrong.
- *Instead:* verifying the whole backup before loading anything. That reads and decrypts it twice, for no case the final counts do not already cover.

### D7. Checking a version 3 backup

`--check` does three things, writing nothing:
- opens the manifest;
- runs the dry run;
- reads and authenticates every segment through to `E`, and checks that each page names a namespace in the manifest, in order.

`holds` is the manifest's report. `already_there` is true when the accounts and every namespace answer *already there*.

### D8. Counted reports

- **The namespace's `report` call** counts with `COUNT(*)` and reads `state`, rather than calling `export_rows`.
- **The move's `import_namespace`** (and version 2 restores) decides with counts first. An empty namespace imports. A namespace whose counts differ from the file's is refused. Only when they are equal does it compare the rows. So a dry run against a large live namespace no longer reads it whole.
- **What stays.** The move's import route and `export_rows` stay for the move's import. The `/ns/<id>/export` route stays for tests. The Worker no longer calls `NamespaceStub::export`, so it goes.

## Risks / Trade-offs

- **[CPU of a backup or restore started by `klenba admin`]** An HTTP request has 30 seconds of CPU. The Worker encrypts or decrypts every byte, and copies each page between JavaScript and WebAssembly. That is an estimated few seconds for 200 MB; the hourly cron has 15 minutes. → Task 5.2 measures it on the real data. If it gets close, raise `limits.cpu_ms`, a cap rather than a cost.
- **[Wall time]** About 250 page calls and 30 part uploads is an estimated one to two minutes. The client's read timeout is 300 seconds of silence.
  - A restore that times out is run again, and carries on (D6).
  - A manual backup that times out is retried by the next hourly check.
- **[Partial namespace after a cut-short restore]** It stays at `seq` 0 and unusable until the restore is run again, as D6 intends. The way out of a bad backup is unchanged: delete and redeploy.
- **[Rolling back]** No schema changes, so the previous release can be redeployed over this one's objects. It cannot read version 3 backups, and it fails to take its own, as today.
- **[Seq gaps]** If a commit ever wrote a revision without taking `next_seq`, D1's counts would be off. → `restore_finish` compares counts and refuses rather than finishing a namespace that does not add up. A test reconciles `backup_start`'s counts against a full `export_rows` on a namespace with updates, moves and deletes.

## Migration Plan

1. Land the change. CI must be green, and the Miniflare suite must pass, including the existing version 2 restore tests.
2. The owner releases a version tag. CI deploys the Worker.
3. At the next hourly check, a version 3 backup is taken.
   - Verify `backed up as …` in PostHog, and the new backup with its size in `klenba admin restore-backup`.
   - Verify that no `blockConcurrencyWhile` errors appear at the top of the hour.
4. Run `klenba admin restore-backup <new> --check` on the live Worker. It should say the server already holds exactly what the backup does, or that it would refuse because changes were made since.
5. Optionally, the owner runs a full-scale restore drill on a `cloudtest` deployment against a copy of the new backup (task 5.3).

**Rollback:** redeploy the previous release. Nothing is migrated, and it serves the objects as before. Its backups fail as they do today, and any version 3 backups stay in the bucket for this release to restore.
