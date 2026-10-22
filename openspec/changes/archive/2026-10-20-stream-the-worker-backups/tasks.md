# Tasks

## 1. Backup format version 3: a sealed stream

- [x] 1.1 Add `format::STREAM` (3), `Sealer` and `Opener` to `klenba_core::backup::format` (design D3): a random 16-byte nonce prefix, `prefix | index` nonces, index, last flag and name in each segment's AAD, `taken_at` at the head of segment 0, and at most 16 MiB of sealed bytes per segment. Verify native tests:
  - a round trip of several segments, fed to the opener whole and a few bytes at a time;
  - each of these refused, without panicking:
    - another key;
    - a renamed backup;
    - the wrong time inside;
    - a flipped byte;
    - a flipped last flag;
    - a segment removed, repeated or swapped;
    - the last segment cut off;
    - bytes after the last;
    - a length over 16 MiB;
  - the version 1 and 2 opener refusing a version 3 object, and the version 3 opener refusing versions 1 and 2.
- [x] 1.2 Add a version 3 vector to `crates/klenba-core/vectors/format-v1.json` (`KLENBA_WRITE_VECTORS=1 cargo test -p klenba-core`), and document version 3 and its segment kinds (D4) in `docs/format.md` "Backups". Verify the diff of the vectors file only adds lines, and `cargo test -p klenba-core` passes.

## 2. A namespace's calls for backing up and restoring

- [x] 2.1 Add `BackupManifest` and `BackupPage` to `klenba_protocol::export` (D4). Then add the namespace calls `backup_start` (D1) and `backup_page` (D2), with the page's end in `X-Klenba-Page-End`, and limits of 2,000 revisions and 50,000 chunk references, which a test route may lower. Verify Miniflare tests through `/ns/<id>/…`:
  - on a namespace with creates, updates, moves and deletes, `backup_start`'s counts and usage equal what `export_rows` holds, and the pages up to S hold exactly its revisions with their chunk lists;
  - a commit after `backup_start` is not in the pages up to S;
  - a chunk uploaded and never committed is in no page;
  - with the limits lowered, pages end at the revision limit and at the chunk-reference limit, never empty, and together still hold every revision once.
- [x] 2.2 Add `restore_status`, `restore_page` and `restore_finish` (D6), and count the `report` call (D8). Verify Miniflare tests:
  - pages loaded into an empty namespace, then finished, report the source's seq, usage and counts, and answer the same changes and revisions feeds;
  - loading every page twice changes nothing;
  - `restore_status` answers *to restore*, *already there* and *refused* in the three cases;
  - `restore_page` is refused over a namespace with `seq` above 0;
  - `restore_finish` is refused when a page is missing, leaving `seq` at 0;
  - `report` agrees with `export_rows` (the existing `the_export_calls_answer_what_the_report_counts`).
- [x] 2.3 Make the move's `import_namespace` decide with counts first (D8). Verify the existing `tests/import.rs` and version 2 restore tests pass unchanged, and a new test: the dry run against a namespace holding other data is refused without reading its rows.

## 3. Taking a streamed backup

Blocked by: 1, 2

- [x] 3.1 Write the backup as an R2 multipart upload in 8 MiB parts (D5): a part splitter, tested natively. Cover segments of any size: every part but the last exactly the part size, and every byte once, in order. Aborting the upload on any failure.
- [x] 3.2 Rewrite `backup::take` to stream: accounts, `backup_start` on each namespace, manifest, pages, `E`, complete, prune (D5). Log `backed up as <name> (<size>)` from the hourly check. Let the test route `__backup_check` lower the page limits and the part size (to R2's 5 MiB minimum). Verify Miniflare tests:
  - the existing `tests/backup.rs` tests, with the backup now opened through `Opener`: the manifest and pages hold what the instance's export holds, and no username is readable;
  - with the limits lowered, a namespace of 1,000 revisions with 4 KiB metadata backs up in many pages and at least 2 parts, and every page appears once, in order.
- [x] 3.3 Update `docs/server.md` "Back up on Cloudflare" and the code comments that describe a backup as one export (`backup.rs`, `import.rs`, `lib.rs`): what a backup holds, that leftover uploads are not in it, and the log line. Verify `cargo test -p klenba-server --test server_doc` and the protocol doc tests pass.

## 4. Restoring a streamed backup

Blocked by: 3

- [x] 4.1 Read backups in 8 MiB ranges (D6), with the opener fed from a ranged reader tested natively against a fake source: ranges of every boundary, and an object shorter than its header. Choose version 2 or 3 from the first bytes. Verify the existing version 2 restore tests (`a_backup_is_checked_then_restored_into_an_empty_worker`, `klenba_admin_restore_backup_lists_checks_and_restores`, `a_restore_is_refused_over_other_data_or_with_another_key`) pass unchanged.
- [x] 4.2 Check and restore version 3 backups (D6, D7): the dry run, pages, finish, then the accounts. Let a test route stop a restore after a given number of pages. Verify Miniflare tests:
  - a backup taken on one instance and copied under another, empty one's prefix is checked, then restored. Its report equals the backup's, a device token from the backup works, and its changes feed equals the source's;
  - a restore stopped after some pages: no device token is accepted; run again, it finishes with the same result;
  - over a namespace with other data, or with another key, refused and nothing changed;
  - a segment removed, or the end cut off, in the copied object: refused, as altered;
  - `--check` on the source instance just after its backup: already there;
  - a backup of a namespace with a leftover upload, restored: no record of that chunk.

  Done 2026-10-19 (`tests/backup.rs`), with two changes from the list above:
  - Namespace objects are named by namespace ID across every test instance. So a backup taken on one instance cannot be restored into another: its namespaces already hold the data there, and the restore would rightly skip them as already there. The restore tests seal a home server's export as a streamed backup instead (`plant_a_stream`), giving namespaces no instance holds. The Worker's own streamed backups are opened in full by `a_backup_holds_the_instance…` and `a_big_namespace_backs_up…`, and checked as already there by `the_workers_own_backup_checks_as_already_there…`.
  - The leftover upload is checked at the backup, not after a restore: `the_pages_hold_the_namespace_as_it_was_when_its_copy_began` (`tests/backup_pages.rs`) shows no page carries its record, so a restore has none to write.
- [x] 4.3 Update `docs/server.md` "Restore on Cloudflare": running an interrupted restore again, and the accounts coming last. Verify the doc tests pass, and every documented command still matches `klenba admin restore-backup --help`.

## 5. Integration and the live Worker

Blocked by: 4

- [x] 5.1 Run CI's checks locally (`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, the two wasm32 checks), `cargo test -p klenba-worker -- --ignored`, and `npx wrangler deploy --dry-run` in `crates/klenba-worker`. Push, and verify every CI job passes on the pushed commit.

  Done 2026-10-19: everything passed locally, then CI on 1e5c89e (run 807). Getting there took three fixes on the way:
  - rustls updated to 0.23.46 for RUSTSEC-2026-0346 to 0349;
  - three zbus crates RustSec marks unmaintained ignored in `deny.toml`, until keyring's Secret Service backend moves to zbus 6;
  - CI's caches saved before the tests run. The runner deletes an entry unused for 7 days, and every cold run on the home runner passed its 20-minute limit before reaching the save at the end.

  The macOS lock test also retries taking the lock now, not only checking it.
- [x] 5.2 (Owner) Release with a version tag. After the next hourly check:
  - PostHog shows `backed up as …` and no `blockConcurrencyWhile` error;
  - `klenba admin restore-backup` lists the new backup and its size;
  - `--check` on it reports what it holds;
  - the backup's CPU time, from its trace, is recorded here, and is under half of 30 seconds when taken by `klenba admin backup`. Otherwise raise `limits.cpu_ms` in `wrangler.toml`.

  2026-10-20: v0.1.4 (e3cae66) deployed at about 00:29 UTC. The 01:00 check logged `backed up as 20261020T010017Z (172885502 bytes)` at 01:02:29, after reading the owner's namespace in pages of 2,000 revisions up to seq 242,904. PostHog shows no `blockConcurrencyWhile` error and no failed backup after the deploy; the last were at 00:00:48, from 0.1.3. Still to do: the listing, `--check`, and the CPU time.

  Done later on 2026-10-20, on 0.1.5: `klenba admin restore-backup` lists `20261020T010017Z  taken 2026-10-20 11:30  164.9 MiB` (172,885,502 bytes), and `--check` reports 1 user, 1 invite, 2 devices and 1 namespace at sequence 242904, 19.6 GiB, 242736 entries, 242904 revisions and 125197 chunks, with an import refused because the Worker already holds accounts. The trace's `scheduled` span (trace 5B0ADB6555845EDB6D53EE7021762077) records `cpu_time_ms` 4741 over a wall time of 131 s. `klenba admin backup` runs the same `backup::take`, so its CPU is about 4.7 s, under half of 30 s: `limits.cpu_ms` stays at its default.
- [x] 5.3 (Owner, optional) A restore drill at full scale:
  1. Deploy `cloudtest`.
  2. Copy the new backup into `klenba-test` under `backups/`.
  3. Run `klenba admin restore-backup <name> --server <cloudtest>`.
  4. Record that its report agrees with the backup's.
  5. Delete `cloudtest`.

  Done 2026-10-23, after the change was archived:
  - `20261020T010017Z` was copied into a new `klenba-test` with `wrangler r2 object get`/`put --remote`, and `cmp` found it byte for byte the same.
  - `cloudtest` was deployed at c6d3cd1 (the same Worker code as 54319fd) on `klenba-cloudtest.wellstocked.workers.dev`, with no route; `api.klenba.app` kept answering as 54319fd.
  - With a throwaway admin token and the real backup key set, `--check` reported the same counts as on the live Worker, and that the server was empty.
  - The restore took about 50 s. It reported 1 user, 1 invite and 2 devices, and the namespace's sequence value 242904, 19.6 GiB, 242736 entries, 242904 revisions and 125197 chunks, each "as in the backup".
  - Then the Worker was deleted, and `klenba-test` emptied (the backup, and one the 09:30 hourly check took of the empty server) and deleted, along with the local copy.

  `wrangler` 4.145.0 has no `r2 object list`, so the bucket was emptied in the dashboard.
