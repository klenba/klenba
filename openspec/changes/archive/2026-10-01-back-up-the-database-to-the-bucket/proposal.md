# Proposal

## Why

A server's chunks can now live in a bucket, but its database still lives only in its data directory. On the owner's server that makes the home machine the one thing whose loss would lose everything: without the database, nothing records which chunks make up which file or who may read them. Backing up means stopping the server and copying the directory by hand (`docs/server.md`, "Back up"), which nobody does every day. The move to Cloudflare will take several changes, so the database needs a safe copy off the machine meanwhile.

## What Changes

- **Backups every day, to the same bucket as the chunks.** A server with a backup key takes a consistent copy of its database while it runs, together with its secret (`server.key`). It encrypts both into one object and stores it under `backups/` in the chunk bucket. When the newest backup is more than a day old, it takes a new one at once, so restarts never push a backup back. A failed backup is logged and tried again an hour later.
- **Encrypted with a key only the owner keeps.** `klenba-server admin backup-key` prints a new random key, to keep in a password manager and hand to the server in a file, the way the S3 secret key is. A backup cannot be read, or altered undetected, without that key. A bucket then reveals nothing on its own: chunks and backups are both encrypted.
- **The 7 newest are kept.** Older ones are removed only after a new backup has been stored.
- **`klenba-server admin backup`** takes one on demand, even while the server runs.
- **`klenba-server admin restore-backup`** lists the backups. Given one's name, and with the server stopped, it restores that backup into the data directory, even an empty one on a new machine. It checks the backup before changing anything, and moves the current database and secret aside rather than overwriting them.
- **New settings:** the backup key, from `KLENBA_BACKUP_KEY` or a file named by `backup_key_file`, never from the config file itself. Backups need the `s3` chunk store.
- **Servers without a bucket, or without a key,** back up as before.
- Not in this change: backups to another bucket or provider, choosing the schedule or the number kept, point-in-time recovery, backing up the chunks (they are already in the bucket).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`:
  - the backup key settings, added to Configuration;
  - new requirements for daily encrypted backups, the backup key, and restoring a backup.

## Impact

- `crates/klenba-server`:
  - a new `backup` module: taking the copy, the encrypted format, storing, listing and removing backups in the bucket, and restoring;
  - `config.rs`: the backup key settings;
  - `lib.rs`: the hourly loop checks whether a backup is due;
  - `main.rs`: the `admin backup-key`, `admin backup` and `admin restore-backup` commands;
  - `blob/s3.rs`: storing, fetching, listing and removing objects under `backups/`.
- Dependencies: `chacha20poly1305`, which is already in the workspace through `klenba-core`, becomes a direct dependency of the server. No new crates.
- `docs/server.md`: setting up the key, what a backup holds, and restoring on a new machine, replacing the manual steps for servers with a bucket.
- No protocol, client or database schema changes. The owner's server needs a backup key before its first backup: a new setting in its environment file and one more mounted secret.
