# Proposal

## Why

klenba moved to Cloudflare on 2026-10-02, and its data now lives in Durable Objects, which nothing backs up. At home, the server sealed a copy of its database with the owner's backup key every day and kept the last 7 in the bucket. That stopped with the move, and was left for this change. Without it, a deleted or broken Worker loses every account, folder and history. Only the encrypted chunks in R2 would be left, and nothing could read them.

## What Changes

- **Nightly backups, taken by the Worker.**
  - An hourly cron trigger checks the backups, and takes one when there is none, or the newest is more than a day old, as the home server does.
  - A backup is the move's export: the accounts, every namespace, and the server secret. It is sealed with the owner's existing backup key, a Worker secret, `KLENBA_BACKUP_KEY`.
  - Each is stored in the chunk bucket under `backups/`, with an extension of its own, so the home server's backups there are neither counted nor removed.
  - The 7 newest are kept. A Worker without the key takes none.
- **`klenba admin backup`** takes one at once, and prints its name.
- **Restoring, into a freshly deployed Worker.**
  - `klenba admin restore-backup` lists the backups, newest first.
  - `klenba admin restore-backup <name> --check` opens a backup on the Worker, checks it, and changes nothing.
  - `klenba admin restore-backup <name>` imports a backup into a Worker whose objects are empty, with the move's import, and compares the result with the backup. It then says when the backup was taken, and that every computer that synced since must sign out and in again.
  - Getting an empty Worker is deleting it and deploying it again. `docs/server.md` gives the steps: check, delete, deploy, set the two secrets, restore.
- **The sealing moves to `klenba-core`,** shared by the home server and the Worker. The home server's backups are unchanged. The Worker's are a new version of the same format, which the home server refuses as not its kind.
- **Not here:**
  - restoring a Worker backup into a home server;
  - restoring one object, or a point in time, with Durable Objects' own recovery;
  - keeping the Worker's current data aside during a restore.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: nightly encrypted backups on Cloudflare, `klenba admin backup`, and restoring a backup into a freshly deployed Worker.

## Impact

- `crates/klenba-core`: the backup key, names and sealing, moved from `klenba-server`, with a second version for the Worker's backups.
- `crates/klenba-server`: uses them from `klenba-core`, unchanged in behavior.
- `crates/klenba-worker`:
  - a scheduled handler and an hourly cron trigger in `wrangler.toml`;
  - a call on each kind of object that answers its rows;
  - admin routes to back up, list, check and restore;
  - a test route that runs the hourly check on a test instance's clock;
  - the test key in `tests/miniflare.mjs`.
- `crates/klenba-client`: `klenba admin backup` and `restore-backup`, and their calls in the API client.
- `docs/server.md`: backups on Cloudflare, and restoring one.
- The owner's Cloudflare account: the `KLENBA_BACKUP_KEY` secret on the Worker.
