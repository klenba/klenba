# Design

## Context

- **The data directory** holds:
  - `klenba.db`: SQLite in WAL mode, so its latest writes may still sit in `klenba.db-wal`;
  - `server.key`, the 32-byte secret behind the stable fake login salts;
  - `chunks/`, which is empty on a server whose chunks are in a bucket.

  `serve` holds `server.lock`, so only one server runs on a data directory. Admin commands other than `move-chunks` open the database while the server runs.
- **The bucket** is reached through `S3BlobStore`: presigned requests (`rusty-s3`) over `reqwest`, retried three times, with every chunk under `chunks/`. The prefix was chosen to leave room for other things, backups among them. The in-process `TestBucket` stores, fetches, lists and deletes any key, with signatures checked.
- **The hourly loop in `lib.rs`** runs cleanup, and the sweep every 24th run. The server's clock is a `Clock` that tests control.
- **Settings:** the S3 secret key comes from `KLENBA_S3_SECRET_ACCESS_KEY` or a file named by `s3_secret_access_key_file`, and is refused inside the config file (`config.rs`). On the owner's server it is a Docker secret mounted at `/run/secrets/s3_secret`.
- **`klenba-core`'s envelope format** covers what clients encrypt under their own keys (`docs/format.md`). The server has never encrypted anything of its own.
- **`tests/server_doc.rs`** runs every `klenba-server` command shown in `docs/server.md`, with a `TestBucket` for the ones that need a bucket.

## Goals / Non-Goals

**Goals:**

- A copy of the database and secret off the machine at most a day old, taken without stopping the server.
- A bucket that reveals nothing without keys the owner holds elsewhere.
- Rebuilding the server on a new machine from the bucket, the backup key and the settings alone.

**Non-Goals:**

- Backups to a different bucket or provider, or of a server whose chunks are on disk.
- Choosing when backups run or how many are kept.
- Streaming or multipart uploads for very large databases.
- Making clients notice on their own that their server went back in time (see Risks).

## Decisions

### D1. The chunk bucket, under `backups/`

Backups go to the bucket the chunks are in, as `backups/<name>.klenba-backup`, where the name is the UTC time taken, `20261001T030000Z`. That form sorts by time and is safe in any key or file name. Listing the prefix finds them; parsing the name gives their time.

- **Why:** the owner has one bucket, one set of credentials, and one place that already has to survive the machine.
- **Alternative: a second bucket with its own settings.** Rejected for now: more settings, and no gain while both would sit with the same provider under the same account.
- **Backups need the `s3` store,** so a backup key with the `disk` store is refused as a setting (spec, Configuration). A server with its chunks on disk keeps the manual backup.
- **`S3BlobStore` gains four plain object operations** for keys under `backups/`: store, fetch, list with sizes, and remove. The chunk operations are unchanged, and backups stay out of the `BlobStore` trait: they exist only with a bucket.

### D2. A consistent copy while serving

`VACUUM INTO '<data dir>/backup.tmp'` writes a complete, compacted copy of the database as of one read snapshot. Under WAL it runs beside writers without blocking them. The copy is opened read-only and must pass `PRAGMA quick_check` before it is used. The temporary file is removed before and after, whatever happened.

- **Alternative: copying `klenba.db`.** Rejected: it can miss what is still in the WAL, or catch a half-written page.
- **Alternative: SQLite's online backup API.** Rejected: `sqlx` does not expose it, and `VACUUM INTO` gives the same consistency in one statement.

### D3. The encrypted format

```text
object   = magic "KLBACKUP" (8) | version 1 (1) | nonce (24) | ciphertext || tag (16)
AAD      = magic | version | name            e.g. "...20261001T030000Z"
plain    = taken_at (8, big-endian Unix seconds) | server secret (32) | database copy
cipher   = XChaCha20-Poly1305 under the 256-bit backup key, random nonce
```

- **Binding to the name:** the name is in the associated data and `taken_at` is inside the plaintext. A backup renamed to pass as another fails authentication, and restore also checks that `taken_at` matches the name.
- **The key** is 32 bytes from the operating system's random generator, written as 64 hex digits. It is kept in a type whose `Debug` hides it and which is zeroed on drop.
- **The `chacha20poly1305` crate is used directly,** the version `klenba-core` already uses, so nothing new enters the lockfile.
- **Alternative: `klenba-core`'s envelope format.** Rejected: its contexts and key IDs describe client objects under client keys, and a server-side backup does not belong in the client format document. The version byte leaves room for a different layout later.
- **Whole-object, in memory.** The database holds only metadata: the owner's is a few MiB, and the size is recorded in task 6.2. A single PUT takes up to 5 GiB on R2 and S3. Memory at backup time is about twice the database's size. A chunked format with a multipart upload can come behind the version byte if a database ever grows large.

### D4. When: an hourly check, due after a day

On each run of the hourly loop, the first of which comes at startup, the server lists `backups/`. It takes a backup when there is none, or when the newest is more than 24 hours older than the clock.

- **Why:** a schedule from the newest backup's time survives restarts, and a failed backup is simply due again an hour later.
- **Alternatives rejected:**
  - "Every 24 hours from startup": a server restarted daily would never back up.
  - "At 03:00": needs a time zone setting, for nothing gained.
- **A backup's steps:** copy (D2), seal (D3), store, then prune (D5). A failure at any step is logged with its cause and leaves the bucket as it was, apart from the new object once it has been stored.
- **The check needs no state on the server;** the bucket is the record. Listing a handful of keys once an hour costs nothing.
- **`admin backup`** runs the same steps at once, whether or not one is due, and prints the name. It may run beside a serving server. Two backups in the same second would have the same name; the second replaces the first, which does no harm.

### D5. Keeping the 7 newest

After a backup is stored, the server lists `backups/`, sorts by name, and removes all but the newest 7.

- **Only after a successful store,** so a run of failures never eats into the good backups.
- **A failed removal** is logged and retried after the next backup.
- **Only keys that parse as backup names are touched,** so anything else the owner keeps under `backups/` is left alone.

### D6. The backup key setting

- **Where it comes from:** `KLENBA_BACKUP_KEY`, or the file named by `backup_key_file` (`KLENBA_BACKUP_KEY_FILE`). A `backup_key` inside the config file is refused, as the S3 secret is.
- **What counts as invalid:** a malformed or unreadable key, or a key without the `s3` store. Either stops startup with an error naming the setting.
- **`Config` gains `backup_key: Option<BackupKey>`,** and no key means no backups.
- **`admin backup-key`** runs before any configuration is loaded, so it works anywhere, even in a fresh container. It prints the key alone on standard output (`> backup_key` then produces the file) and the advice on standard error.
- **On startup,** a server with a key logs whether backups are on, and the name of the newest backup or that none exists yet.

### D7. Restoring

`admin restore-backup` with no name lists `backups/`, newest first, with each backup's time and size. With a name:

1. **Take `server.lock`,** refusing like `move-chunks` when the server runs. Create the data directory if it is missing.
2. **Fetch and open the backup** with the key. A failed authentication reads as "cannot be read with this backup key, or it was altered"; `taken_at` must also match the name.
3. **Write the database** to `klenba.db.restoring` and check it: it passes `quick_check` and has the migrations table, so it is a klenba database. Any failure removes the temporary file and changes nothing.
4. **Move aside** whichever of `klenba.db`, `klenba.db-wal`, `klenba.db-shm` and `server.key` exist, renaming each to `<name>.replaced-<UTC time>`. Nothing is deleted. The journal files have to go too: SQLite would otherwise replay the old WAL into the restored database.
5. **Put the backup in place:** rename the temporary database to `klenba.db`, write `server.key` with mode 0600, create `chunks/` as `init` would, and flush the files and the directory.
6. **Report** what was moved aside and when the backup was taken, and say that every computer synced since then must sign out and in again (see Risks).

The restored database records the bucket it used (`server_meta.chunk_store`), so `serve` starts only with the same bucket settings. It applies any migrations newer than the backup, as with any upgrade.

## Risks / Trade-offs

- **[A restore puts the server back in time]** Computers that synced after the backup was taken have cursors past the restored sequence values. Until a restored namespace's sequence overtakes them, they would miss other computers' changes. Their records also name files the server no longer has. → `restore-backup` says that every such computer must sign out and in again. A fresh sign-in's first sync merges the folder with the server: identical content is adopted, and local files the server lacks are uploaded (`client-sync`, "First sync merges identical content"). Making clients detect this on their own, for example with a restore marker the server reports, is left to a later change.
- **[Two servers on one bucket]** A restored copy started beside the old server would run cleanup and the sweep on the same bucket, each from its own database, and could remove the other's chunks. → Restoring replaces a server; it is not for running a second one. The docs say so, and the check on the owner's server (task 6.2) only reads the restored database with `admin users`, and never serves it.
- **[A lost backup key makes every backup useless]** → `admin backup-key` and the docs say to keep the key apart from the server and the bucket. The docs' restore walk-through starts from the key.
- **[Memory at backup time is about twice the database size]** → The database holds metadata only. The version byte allows a streamed format later.
- **[A clock far in the future, then corrected]** would make the newest backup look recent, and delay backups until the clock catches up. → Backups use the same clock as everything else on the server. It is logged at startup with the newest backup's name, so a wrong clock is visible.
- **[Backups hold `server.key`]** → Anyone holding both the bucket and the backup key can act as the server. That is the same as holding the server itself, which is what the backup key is kept apart for.

## Migration Plan

1. Deploy the new image. With no key set, nothing changes.
2. Run `admin backup-key` and put the key in the password manager and in `~/klenba-server/backup_key`, owned by the container's user and readable only by it. Mount it as `/run/secrets/backup_key`, and add `KLENBA_BACKUP_KEY_FILE=/run/secrets/backup_key` to the environment file.
3. Restart. The first backup is taken at startup; `admin restore-backup` lists it.
4. Check a restore into a scratch volume, reading it with `admin users` only.

**Rollback:** remove the setting and restart. The backups in the bucket stay and do no harm.
