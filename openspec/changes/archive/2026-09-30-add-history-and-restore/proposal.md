# Proposal

## Why

The server already keeps every revision of every file, including files that have been deleted (`namespace-sync`, "Committed data is retained"), but nothing lets anyone reach them. A way back after a bad edit, a mistaken delete, or a mass deletion confirmed and then regretted is what makes a sync service safe to trust with real files. The data is already there; this change makes it usable.

## What Changes

- **`klenba history <path>`**
  - For a file: its versions, newest first, with the local time, the computer that saved each one, and its size. This also works for a file that has since been deleted.
  - For a folder: a timeline of the changes inside it, grouped by time and computer (for example "deleted 212 files").
- **`klenba restore <path>`** puts a path back:
  - a file to an earlier version (`--version N`, a number from `klenba history`, or `--at <time>`);
  - a deleted file to the last version it had (the default when nothing is at the path now);
  - a folder, with everything in it, as it was at a point in time (`--at <time>`). A time copied from `klenba history` restores the folder as it was just before that change.
- **A restore never deletes or moves anything.** It works by path:
  - where something is now, the old content is put back in place, and the replaced version stays in history;
  - where nothing is now, the old file or folder is brought back;
  - anything added since that time is left alone;
  - a file moved away since then comes back as a copy at its old path.
- **Every restore asks first.** It shows how many files it will bring back, put back and leave alone, then asks. `--yes` skips the question for scripts; without a terminal and without `--yes`, it refuses.
- **A restore is an ordinary commit.** Nothing is uploaded again, because the old content's chunks are still on the server. Other computers pick up the restore like any other change, and the restore shows up in the history, so it can be undone the same way.
- **Server:** a revision feed, `GET /v1/namespaces/{ns}/revisions?since=N`, returning every revision in the order it was saved, with when and by which device. Each revision now records its sequence value; a migration numbers the existing ones.
- **Client:** keeps a local copy of the account's history, fetched from the feed and then updated with only what is new.
- **Local time everywhere.** Every time klenba shows (`history`, `status`, `devices`) or reads (`--at`) is in the computer's local time zone.
- Not in this change:
  - removing old versions to save space (history is kept forever, as now; a retention policy belongs with storing chunks in S3 or R2);
  - restoring to a different path;
  - any interface other than the command line.

## Capabilities

### New Capabilities
- `client-history`: `klenba history` and `klenba restore`: finding versions and points in time, what a restore changes and never changes, asking first, and the local copy of the history.

### Modified Capabilities
- `namespace-sync`: a revision feed; every revision records its sequence value.
- `client-account`: `klenba status` and `klenba devices` show times in the computer's local time zone.

## Impact

- **Server:** a migration adding the sequence value to revisions, a store method for the feed (with conformance tests), the new route, and `docs/protocol.md`.
- **Protocol:** one new endpoint. Nothing existing changes, so older clients keep working. A newer client talking to an older server says the server needs updating.
- **Client:** the feed in the API client, a state database migration for the local history, the two commands, the restore planner (run under the existing one-sync-at-a-time lock), and local time in place of the hand-written UTC formatting.
- **Docs:** history and restore in `docs/client.md`.
- **Deployment:** the server on 192.168.1.116 needs rebuilding and restarting before clients can use history; it applies the migration at startup.
