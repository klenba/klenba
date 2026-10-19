# Proposal

Status: ready-for-agent

## Why

The Worker has taken no backup since 2026-10-03. The newest is `20261003T010126Z`, 11 MiB. Since then the hourly check has failed every hour. PostHog shows `blockConcurrencyWhile() waited for too long … the Durable Object was reset` on the owner's namespace object, followed by `a backup failed (internal: internal error)`. That is 247 failures between 2026-10-09 and 2026-10-19, and PostHog only holds logs from 2026-10-09.

The owner's folder grew to about 242,000 entries. A backup copies each namespace whole, in one call to its object, and holds the whole copy in the Worker's 128 MB three times over: the rows, their JSON, and the sealed bytes. So a backup now outruns the object's 30-second limit for one call, and would outgrow the memory if it did not. A restore loads each namespace whole in one call too, so even a backup that existed could not be restored at this size.

Each failed attempt also resets the owner's namespace object, failing whatever the owner's computers were asking it at the time.

## What Changes

- **Backups taken in pieces, whatever the size of the data.**
  - Each namespace is copied as it was at one moment, its sequence value at the start. The copy is read in many short calls, each answering a bounded page of revisions and the chunk records they use.
  - The pieces are sealed one by one and stored as they come, so the Worker never holds more than a few pages at once.
  - Uploads that were never committed are not copied: their records are leftovers that cleanup removes anyway.
- **A new, streamed version of the backup format,** version 3. A backup is a sequence of separately sealed segments. Removing, reordering or cutting off a segment fails authentication, as does changing any byte.
- **Restores in pieces too, and resumable.**
  - A restore reads the backup in ranges and loads it into each namespace page by page.
  - Interrupted, it is run again and carries on.
  - The accounts are restored last, so no computer can sign in to a half-restored server.
- **Reports counted, not copied.** What a namespace reports after an import or restore is counted in place, rather than read whole.
- **Version 2 backups still restore,** so the two backups taken before this change stay usable until the newest 7 replace them.
- **A backup that succeeds is logged with its name and size,** next to the existing log line when one fails.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`:
  - *Backups on Cloudflare*:
    - what a backup holds: the records of committed chunks only;
    - a backup taken whatever the size of the data, and logged;
    - a backup that has lost or reordered pieces is refused.
  - *Restoring on Cloudflare*:
    - a restore that stopped part way can be run again;
    - the accounts come last;
    - version 2 backups still restore.

## Impact

- `crates/klenba-core`: the streamed sealing and opening (backup format version 3), its test vector, and `docs/format.md`.
- `crates/klenba-protocol`: the backup's manifest and page types.
- `crates/klenba-worker`:
  - namespace calls to start a backup, answer a page, restore a page and finish a restore;
  - counted reports;
  - no schema change;
  - the backup written as an R2 multipart upload, and read back in ranges;
  - success logged.
- `crates/klenba-client`: none expected. The admin routes and their answers keep their shape.
- `docs/server.md`: what a backup holds, and running a restore again.
- Deploying: by the owner, with a release tag. The first hourly check after the deploy takes a backup.
