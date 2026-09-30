# Tasks

## 1. Server: the revision feed

- [x] 1.1 Add a migration giving `revisions` a `seq` column, numbering existing revisions by insertion order within each namespace, checking that each entry's latest revision has the entry's current `seq`, and refusing to start with the database unchanged on a mismatch; make every commit write the operation's `seq` to its revision; verify a migration test that builds a database with the old schema, commits through it, migrates and checks the numbering, and another that corrupts one entry's `seq` and sees the refusal
- [x] 1.2 Add the revision feed to the store trait (revisions after a sequence value, in order, with chunks, time and device, paged); verify conformance tests for order, paging, superseded revisions, a deleted entry's last revision, and device and time
- [x] 1.3 Serve `GET /v1/namespaces/{ns}/revisions?since&limit` with the changes feed's access rules, and document it in `docs/protocol.md`; verify HTTP tests for each namespace-sync "Revision feed" scenario, including another account's namespace

## 2. Client: the local history

- [x] 2.1 Add the revision feed to the API client, mapping a missing endpoint to "the server needs updating"; verify tests against the test server, and against a route that answers 404
- [x] 2.2 Add a state database migration for `history` (each revision's chunk list stored with it) and `history_cursor`, and fetch the feed past the cursor, decrypting each revision's metadata and marking unreadable ones; verify tests that a second fetch takes only new revisions, that an unreadable revision is kept and marked, and that logout removes it

## 3. Client: times and questions

- [x] 3.1 Replace `format_time` with local time using `chrono::Local` (`YYYY-MM-DD HH:MM`, seconds in the log file) in `status`, `devices` and the log, and add parsing of `--at` times (the three forms, the earlier of two repeated times, a skipped time refused); verify unit tests with fixed time zones, including both daylight saving edges, and the client-account "Times in local time" scenarios
- [x] 3.2 Compute the state at a sequence value and at a time (strictly before it), and resolve paths by walking parents with the sync's name normalization; verify unit tests, including a path that differs in case and Unicode form
- [x] 3.3 Compute a path's versions (every entry at the path over time, content-changing revisions only, numbered from the oldest, renames and moves as notes) and a folder's timeline (grouped by computer and minute, counts of added, changed, deleted and moved); verify unit tests for each client-history "History of a file" and "History of a folder" scenario

## 4. Client: restore

- [x] 4.1 Write the restore planner as a pure function: every row of design D7, parents created first, derived IDs, old metadata kept, moved-away files copied, a file and folder mismatch reported, and nothing ever deleted or moved; verify unit tests for each row and each "What a restore puts back" and "A restore never deletes or moves" scenario
- [x] 4.2 Run a restore under the sync lock: sync first (stopping if it pauses), refresh the history, plan, show the summary and ask (`--yes`; `NeedsConfirmation` without a terminal; "nothing to restore"), commit in batches of at most 1000 with parents first, then sync again; verify integration tests for "A restore asks first", "A restore is a sync" and "An interrupted restore"
- [x] 4.3 Add `klenba history [path]` and `klenba restore <path> [--version N | --at <time>] [--yes]`, with paths inside the synced folder, and a "Getting files back" section in `docs/client.md`; verify binary tests for the listings, the question, `--yes`, refusing without a terminal, a path outside the folder, and the documentation test finding both commands in `klenba --help`

## 5. End to end

- [x] 5.1 Add two-computer integration tests over a real test server: restore a deleted file, an earlier version, and a folder after a mass deletion confirmed with `--allow-deletes`, each arriving on the other computer; a moved-away file comes back as a copy; a restore waits for the background sync's cycle; a restore undone by another restore; verify they pass under `cargo test --workspace` on both CI jobs
- [x] 5.2 Upgrade the real server: back up its data volume, rebuild and restart, and confirm the migration ran; then on Omarchy, with real data, list the history of the video folder, delete a few files, restore them, and check their checksums; verify each step is observed working, with results recorded here
  - 2026-09-30, the server on 192.168.1.116 behind Nginx Proxy Manager, and Omarchy with the video folder (147 files, 1.07 GB) from `add-background-sync`'s real-data test.
  - Backup: the server stopped, and its data volume archived to a 1.1 GB file.
  - Upgrade: rebuilt and restarted. The migration numbered the existing history with no mismatch, and the server started normally (health 200).
  - Omarchy's client updated and background sync restarted; `klenba status` shows local time.
  - `klenba history` of the whole folder, the video folder and one video listed the real history, including the signed-out test computer as "a removed computer (24eb6bf2)".
  - Three videos deleted; background sync deleted them on the server at 15:49:13.
  - `klenba restore 20240712 --at "2026-09-30 15:49"` without `--yes` showed "3 files brought back" and refused. With `--yes` it restored them in 0.8 s, uploading nothing, and all three were identical to the originals (SHA-256).
  - The folder's history showed the deletion and the restore as one line, "added 3 files, deleted 3 files", since they fell in the same minute on the same computer: the grouping question in the design, seen in real use.
  - Found along the way: `klenba status` fails outright ("the server returned an error (502)") while the server is down, instead of showing what it knows locally. Left for a follow-up.
