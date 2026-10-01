# Tasks

## 1. The backup key

- [x] 1.1 Add the backup key and its settings (design D3 and D6):
  - a key type: 32 random bytes, parsed from 64 hex digits (surrounding whitespace ignored), with `Debug` hiding it and zeroed on drop;
  - `KLENBA_BACKUP_KEY`, or `backup_key_file` / `KLENBA_BACKUP_KEY_FILE`;
  - `backup_key` refused inside the config file;
  - malformed, unreadable, or set without the `s3` store: an invalid setting, naming it.

  Verify config tests for each Configuration scenario in the spec delta, plus the environment and file forms. Add the settings to the table in `docs/server.md`.
- [x] 1.2 Add `klenba-server admin backup-key`, run before any configuration is loaded: the key alone on standard output, the advice on standard error. Verify a binary test runs it twice, gets two different lines of 64 hex digits and nothing else on standard output, and loads a configuration with one of them as `KLENBA_BACKUP_KEY`.

## 2. The backup format and the bucket

- [x] 2.1 Give `S3BlobStore` plain object operations for keys under `backups/` (D1): store, fetch (none when missing), list with sizes, remove. Verify `TestBucket` tests: a round trip, a missing key, listing only `backups/` (not `chunks/`), and removal. The chunk listing still sees only chunks.
- [x] 2.2 Seal and open a backup (D3): magic, version, nonce, and XChaCha20-Poly1305 with the name in the associated data; `taken_at` and the secret before the database. Verify unit tests for:
  - a round trip;
  - a wrong key, a renamed backup, a flipped byte, a truncated object, and a `taken_at` that does not match the name, each refused;
  - the sealed bytes containing neither SQLite's header nor a username from the database.
- [x] 2.3 Take a consistent copy of the database while serving (D2): `VACUUM INTO` a temporary file in the data directory, `quick_check` it, and remove the temporary file whatever happens. Verify a test that copies while commits run in parallel: the copy passes the check, holds every entry committed before it began, and leaves no temporary file.

## 3. Backing up

- [x] 3.1 Take a backup end to end: copy, seal, store as `backups/<UTC time>.klenba-backup`, then keep the 7 newest (D4, D5). Add `klenba-server admin backup`, which prints the name. Verify `TestBucket` tests:
  - a backup is stored under its name;
  - an eighth removes the oldest, leaving 7;
  - other keys under `backups/` are left alone;
  - with the bucket stopped, the error names the cause and nothing is removed;
  - `admin backup` beside a running test server stores one and prints its name.
- [x] 3.2 Check hourly whether a backup is due (D4), the first check at startup, and log at startup whether backups are on and the newest backup's name. Verify tests with the controlled clock:
  - no backups: one at startup;
  - newest 23 hours old: none at startup, one at the first check after it is more than a day old;
  - no key: never;
  - a failed backup: tried again at the next check.

## 4. Restoring

- [x] 4.1 Add `klenba-server admin restore-backup` without a name: every backup, newest first, with when it was taken and its size (D7). Verify a test lists three backups in that order and changes nothing in the data directory.
- [x] 4.2 Restore a named backup (D7, steps 1 to 6):
  - take `server.lock`;
  - fetch, open and check the backup and the database inside it;
  - move `klenba.db`, `klenba.db-wal`, `klenba.db-shm` and `server.key` aside as `<name>.replaced-<UTC time>`;
  - put the backup's files in place, with `server.key` at mode 0600, and create `chunks/`;
  - report when the backup was taken and that computers synced since must sign out and in again.

  Verify tests for:
  - the refusal while the lock is held;
  - a wrong key, an altered backup and a backup that is not a klenba database, each changing nothing;
  - the files moved aside and still there, journal files included;
  - the secret's mode;
  - restoring into an empty directory;
  - the printed advice.
- [x] 4.3 Rebuild a server from its bucket. Start a test server on a `TestBucket` with a backup key, sign up and sync files from a client, and take a backup. Stop the server, restore into a new empty data directory, and start a server there on the same bucket. Verify every file downloads byte for byte.
- [x] 4.4 Document backups in `docs/server.md`: setting up the key with Docker (the secret file's owner and mode), what a backup holds, when backups run and how many are kept, and restoring on a new machine. Include that computers must sign out and in again afterwards, and that a restored server must never run beside the old one on the same bucket. Replace the manual steps for servers with a bucket, and keep them for servers without one. Verify `tests/server_doc.rs` runs every documented `klenba-server` command as written, with a backup key given to its `TestBucket` runs.

## 5. End to end

- [x] 5.1 Verify the whole workspace passes on all three CI jobs, checked on the last pushed commit.
- [x] 5.2 On the owner's server:
  - deploy the new image;
  - create the backup key, keep it in the password manager and mount it as a secret;
  - restart, and see the first backup logged at startup and listed by `admin restore-backup`;
  - restore it into a scratch volume and compare `admin users` there with the live server's, without ever serving the scratch copy.

  Verify each step is observed working. Record the results here, with the database's size and the backup's.
  - 2026-10-01: CI passed all three jobs on `5bf09b7`, the implementation.
  - The owner's server on 192.168.1.116 was rebuilt from `5bf09b7`, with the previous image kept as `klenba-server:before-backups`.
  - A key was made with `admin backup-key` and saved in the owner's password manager. It is mounted read-only as `/run/secrets/backup_key`, owned by the container's user with mode 400, and named by `KLENBA_BACKUP_KEY_FILE`.
  - On restart the log said `backups on; none taken yet`, then `backed up the database as 20261001T004724Z (413785 bytes)` within a second. `admin restore-backup` listed it as 404.1 KiB.
  - It was restored into a scratch volume, `klenba-restore-check`, which printed when the backup was taken and the advice to sign out and in again. That copy was never served.
  - `admin users` on the restored copy and on the live server both said `yuritomanek  active  1.2 GiB of unlimited, 1 device`.
  - The restored database is 413,696 bytes and the backup 413,785. The 89-byte difference is the format's header, time, secret and authentication tag.
