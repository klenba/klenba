# Design

## Context

- **The server stores every revision.** Every commit operation writes a row to `revisions` (parent, kind, name tag, deleted flag, sealed metadata, device, time in Unix seconds) and its chunk list to `revision_chunks`. This includes the last revision of every deleted entry. Nothing ever removes them (`namespace-sync`, "Committed data is retained").
- **The protocol only exposes the present.** The changes feed returns each entry's current state, with empty metadata for deleted entries, so a client cannot see a deleted file's name or any earlier version.
- **Order exists but is not stored per revision.** Every operation takes the namespace's next sequence value, but only the entry's current row keeps it; `revisions` has no sequence column. Only commits insert revisions, one per operation, so insertion order within a namespace is sequence order.
- **Content is keyed per namespace.** A chunk is sealed with the namespace content key and its chunk ID, never with an entry or a revision. A new entry or a new revision can point at any chunk already stored, with no upload. Only the metadata (name, kind, size, modification time, executable bit) is sealed to an entry ID and revision number.
- **Names are encrypted.** The server knows entries by ID and parent ID. It cannot tell which entry is `Photos`; only a client with the namespace keys can.
- **Revoking a device deletes its row,** so the server no longer knows a removed computer's name.
- **The client formats times as UTC** with a hand-written date function (`format_time`), used by `status`, `devices` and the macOS log file. `chrono` (with the `clock` feature) is already a dependency.

## Goals / Non-Goals

**Goals:**
- Every question `history` and `restore` answer is worked out from one ordered list of revisions, the same way on every computer.
- A restore is an ordinary commit, made under the same rules and lock as a sync, so nothing new can go wrong between a restore and the background sync.
- Interrupting a restore and running it again ends in the same place as running it once.

**Non-Goals:**
- Server-side path lookups or snapshots: the server cannot read names.
- Keeping the history copy up to date during every sync. It is fetched when `history` or `restore` runs.
- Keeping removed computers' names.

## Decisions

### D1. History is worked out on the client

The server hands over revisions; the client decrypts them and answers every question: which entry was at a path, what a folder held at a time, which revisions changed content.

- **Alternative: a server endpoint per question** (an entry's revisions, a snapshot at a time). Rejected: the server can only answer by entry ID, and every question the user asks is by path. A snapshot by parent ID would still need the client to walk names, and a per-entry endpoint cannot answer "what was in this folder at 13:30" without one request per entry.

### D2. The revision feed

`GET /v1/namespaces/{ns}/revisions?since={seq}&limit={n}` returns `{"revisions", "cursor", "more"}`, ordered by sequence value, at most 1000 per page. Each revision has the changes feed's fields plus `seq`, `created_at` (Unix seconds) and `device_id` (or null):

```json
{"entry_id", "rev", "seq", "parent_id", "kind", "name_tag", "deleted",
 "encrypted_metadata", "chunks": [{"id", "len"}], "created_at", "device_id"}
```

- `revisions` gains a `seq` column, written by every commit from the operation's sequence value.
- **The migration numbers existing revisions by insertion order** within each namespace (the k-th revision inserted gets sequence value k). It then checks that each entry's latest revision has the entry's current `seq`, and fails, changing nothing, if any differs. It never guesses.
- The feed is a store method, so it is written once and covered by the store conformance suite.
- **Alternative: reuse the changes feed with a flag.** Rejected: its contract is "the current state of each entry", and its paging works on entries, not revisions.

### D3. The local copy of the history

- **Where:** a state database migration adds `history`, one row per revision: entry, revision, sequence value, parent, kind, whether it is live, deleted or unreadable, the decrypted name, size, modification time and executable bit, the chunk list (stored with the row, as the `remote` and `synced` tables store theirs), time saved and device. `meta` gains `history_cursor`.
- **When:** `history` and `restore` fetch everything past the cursor, then answer from the database. The first fetch downloads every revision's metadata once; later ones only what is new.
- **Unreadable metadata:** a revision whose metadata cannot be opened (another key, damage) is kept and marked unreadable, like `remote.unreadable`. It appears in listings as unreadable and is never restored.
- **Logout** deletes it with the rest of the state database.
- **Alternative: keep it current in every sync.** Rejected for now: it would put decryption of every revision into the daemon's cycle for a feature used rarely.

### D4. A path at a point in time

- **The state at a sequence value:** for each entry, its latest revision at or below that value. Paths come from walking parent IDs using the names at that state, compared with the same name normalization as the sync (`entry-naming`), so case and Unicode form match as they do in a sync.
- **A time means "just before it".** `--at T` uses every revision saved strictly before T. `history` shows times to the minute, so a time copied from it gives the state just before that minute's changes, which is what "undo that deletion" needs. Seconds can be given for more precision.
- **Times are local.** `--at` accepts `YYYY-MM-DD HH:MM`, optionally with `:SS`, or `YYYY-MM-DD` (meaning midnight), in the computer's time zone. A time that happens twice when the clocks go back means the earlier one; a time skipped when they go forward is refused with an explanation.

### D5. The versions of a path

- **A path's history** is every entry that was at that path over time, in order, including an entry deleted there and a later one created at the same name.
- **A version** is a revision that changed the file's content or its size, modification time or executable bit. A rename or move is not a new version; it shows as a note in the listing.
- **Versions are numbered from the oldest,** so a number never changes as new versions arrive. `--version N` uses these numbers.
- **The listing** shows the number, the local time, the computer (or "a removed computer" with the start of its ID), the size, and marks the current version, or the last one if the file is deleted.

### D6. The folder timeline

`klenba history <folder>` groups the revisions of everything that was inside the folder at the time of each revision. Revisions are grouped by computer and minute, and each group is summarized as counts of files added, changed, deleted and moved in or out ("deleted 212 files"). Folders are counted only when nothing else happened in the group. Newest first.

### D7. Planning a restore

The restore target is the state of the path at the chosen point: the file's chosen version, the deleted file's last version, or everything under the folder at that time. It is compared with the server's current state, after the pre-sync in D8. Each path in the target becomes one of:

| Current state of the path | Target | Operation |
|---|---|---|
| a file with other content | a file | `update` with the old chunks, and metadata re-sealed for the new revision |
| a file with the same content | a file | nothing |
| empty | a file or folder | `create`, with missing parent folders created first |
| a folder | a folder | nothing (its contents are handled path by path) |
| a folder | a file, or the reverse | left alone and reported |

- **Paths only in the current state are never touched.** A file moved away since then is not at its old path now, so it is created there again as a copy, and the moved one stays put.
- **Old metadata is kept:** the restored file has its size, modification time and executable bit from then, and the name as it was written then. A version from before a rename keeps the name at its path instead: the name in the metadata must match the name tag the server files the entry under.
- **New entries get derived IDs,** in the same way as the sync engine's `derived_id`: from the old entry, its revision, the purpose "restored" and the namespace cursor the plan was made at. A batch retried after a lost response is recognized by `exists`, while a later restore of the same file gets a fresh ID.
- **Commits go in batches of at most 1000 operations,** parents before children. A conflict (someone changed the path in between) is reported and the path skipped; running the restore again re-plans against the new state.
- The planner is a pure function of the history copy, the current state and the target, like the sync planner, and is tested the same way.

### D8. Running a restore

`klenba restore` takes the sync lock through `Syncer`, then:

1. **Syncs,** so any local edit is on the server first and the plan sees it. If this sync pauses (a mass deletion to confirm, a missing folder), the restore stops and says to run `klenba sync` first.
2. **Refreshes the history copy** and plans.
3. **Shows the summary and asks.** For example: "Restoring Photos as it was at 2026-09-30 13:30: 212 files brought back, 3 put back to an earlier version, 12 newer files left alone. Go ahead? [y/N]". An empty plan says there is nothing to restore. Without a terminal and without `--yes`, it fails with `NeedsConfirmation`, as the deletion guard does.
4. **Commits the plan.**
5. **Syncs again,** so the folder shows the result straight away. The background sync is kept out by the lock the whole time.

### D9. Local time

- A single helper, used everywhere times are shown or read, replaces `format_time`, using `chrono::Local`.
- **Shown as `YYYY-MM-DD HH:MM`** in `history`, `status` and `devices`, and with seconds in the macOS log file.
- The journal on Linux adds its own local timestamps, as before.

### D10. Testing

- **Server:**
  - conformance tests for the feed (order, paging, deleted entries' revisions, device and time);
  - a migration test that builds a database with the old schema, commits through it, migrates, and checks the numbering and the refusal on a mismatch.
- **Client unit tests:** the planner, for every row of D7; version numbering and moves; the timeline grouping; parsing times, including daylight saving edges.
- **Integration over a real test server, with two computers:**
  - restore a deleted file, an earlier version, and a folder after a mass deletion confirmed with `--allow-deletes`, and see the other computer receive each one;
  - a moved-away file comes back as a copy;
  - a second run finds nothing to do;
  - a restore waits for the daemon's cycle.
- **Binary tests:** `history` output, the question, `--yes`, and refusing without a terminal.

## Risks / Trade-offs

- [The first history fetch on a large account is big: every revision's metadata and chunk list] → It happens once, in pages of 1000, only when `history` or `restore` runs. Later fetches take only what is new.
- [A large folder restore commits thousands of operations] → Batches of 1000, each its own transaction. An interrupted restore is completed by running it again (D7).
- [Times come from the server's clock] → A wrong server clock shows wrong times. Accepted; the order of revisions is never affected, since it comes from sequence values.
- [Removed computers' names are gone] → Shown as "a removed computer" with the start of the ID. Keeping names would mean changing revocation, which is out of scope.
- [History grows forever] → As today. A retention policy comes with S3 and R2 storage.
- [Restored files have old modification times] → Intended: the file is as it was. The sync treats them like any downloaded file.

## Migration Plan

1. **Back up the server's data volume** before upgrading. The server migration cannot be rolled back by an older binary, which refuses a database with a migration it does not know.
2. Rebuild and restart the server; it applies the migration at startup, and refuses to start, unchanged, if the check in D2 fails.
3. Update the clients. Their state database migration runs on first use. Older clients never call the new endpoint; a new client against an old server says the server needs updating.

## Open Questions

- How many lines `klenba history` shows by default. Settled while building: the latest 20, with `--all` for everything; worth revisiting after real use.
- Whether grouping the folder timeline by minute and computer reads well on real history, or needs a wider window.
