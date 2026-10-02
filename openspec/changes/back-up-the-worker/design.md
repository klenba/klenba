# Design

## Context

- **The home server's backups** (`crates/klenba-server/src/backup/`):
  - the backup key, as 64 hex digits;
  - names: the UTC time, as `20261001T030000Z`, stored as `<name>.klenba-backup`;
  - the format: `KLBACKUP | version 1 | nonce | XChaCha20-Poly1305(taken_at | secret | database)`, with the magic, version and name as associated data;
  - the 7 newest are kept.

  Its last 7 backups are still in `klenba-local/backups/`, kept for a month after the home server retires.
- **The Worker** (`crates/klenba-worker`):
  - the accounts are in one Accounts object, `accounts`, or `accounts/<instance>` in test builds;
  - each namespace is in its own object;
  - chunks are in R2;
  - a namespace's upkeep alarm sweeps only `chunks/<namespace>/`.
- **The export from the move** (`klenba_protocol::export`) already holds everything a server holds, and each kind of object can already read its rows in that shape. `import` already loads it into empty objects:
  - an object is imported when empty;
  - skipped when it holds exactly the rows;
  - refused otherwise.
- **A Durable Object's SQLite cannot be copied as a file:** it is reachable only through queries.
- **The owner:** one user, about 400 KB of rows, `api.klenba.app`. The backup key is in their password manager, and in `~/klenba-server/backup_key` on the home server.

## Goals / Non-Goals

**Goals:**

- A backup a day, without anyone doing anything, readable only with the owner's key.
- Restoring reuses the move's import and its checks, rather than a second way in.
- The home server's backups and the Worker's share a bucket without touching each other.

**Non-Goals:**

- Keeping the Worker's current objects aside during a restore. Restoring replaces them, after deleting the Worker (D6).
- Durable Objects' own point-in-time recovery.
- Backups anywhere but the chunk bucket.

## Decisions

### D1. A backup is a sealed export

- **What is sealed:** `taken_at | the export as JSON`, the move's `Export`, with the server secret inside it. The rows are already in this shape for the import. A database file cannot be copied (Context).
- **Version 2 of the backup format,** with the same magic, nonce, cipher and associated data as version 1. The name in the associated data still refuses a renamed backup. Each reader takes only its own version: the home server refuses a version 2 backup as not one it reads, and the Worker refuses version 1.
- **Stored as `backups/<name>.klenba-worker-backup`.** The extension keeps the two kinds apart in listings and in pruning. The home server's listing already ignores other names under `backups/`.
- *Instead:* one object per Durable Object. That means more objects, and a restore that has to match them up. One file is also what the import already takes.

### D2. The sealing moves to `klenba-core`

- **`klenba_core::backup` gets the key, the names and the format,** moved from `klenba-server`. `seal` and `open` take the version and the bytes after `taken_at`.
  - The home server keeps its version 1 contents (`secret | database`) on top of them.
  - The Worker puts its version 2 export on top of them.
- **`klenba-core` already has** `chacha20poly1305` and `getrandom`, and `getrandom` already has its WebAssembly backend in the Worker's build.
- **The existing tests move with the code:** a wrong key, an altered byte, a renamed backup, the wrong time inside. Tests for version 2 are added, and for each version refusing the other.

### D3. Taking a backup

```text
 cron "0 * * * *" --> scheduled handler (no request, no instance: the real `accounts`)
   no KLENBA_BACKUP_KEY?         --> nothing at all
   list backups/*.klenba-worker-backup; the newest within a day? --> nothing
   Accounts object  -- export call -->  secret + AccountsExport (one read transaction)
   each namespace it names  -- export call -->  NamespaceExport (one read transaction each)
   Export { version, exported_at: now, ... } --> JSON --> seal v2 --> put backups/<name>...
   list again --> delete all but the 7 newest of this kind
```

- **Due rule and retention** are the home server's: due when there is none, or the newest is more than `24 h` old; keep 7. They are plain functions, tested natively.
- **A new `export` call on each kind of object** answers its rows in one read transaction, using the `export_rows` the import's "already there" check uses.
- **The prefix follows the Accounts object.**
  - `accounts` keeps its backups under `backups/`.
  - A test instance's `accounts/<instance>` keeps them under `backups/<instance>/`, so tests sharing one bucket never see each other's.
- **A failure** is logged, and removes nothing. The next hourly check tries again, because the newest is still old.
- **On demand:** `POST /v1/admin/backups` runs the same code at once, whether or not one is due. It answers the name. With no backup key set, it answers 404, as an admin route does without its token, with a message saying to set `KLENBA_BACKUP_KEY`. No new error code reaches the protocol.
- **Size:** the export is held whole in the Worker's memory, sealed, and put. A household's rows are megabytes at most, against a 128 MB limit.

### D4. Admin routes and `klenba admin`

| Route (admin token) | Answers | `klenba admin` |
|---|---|---|
| `POST /v1/admin/backups` | the new backup's name | `backup` |
| `GET /v1/admin/backups` | name, taken_at, size, newest first | `restore-backup` |
| `POST /v1/admin/backups/<name>/check` | taken_at, what it holds, whether this server is empty | `restore-backup <name> --check` |
| `POST /v1/admin/backups/<name>/restore` | taken_at, the backup's report, the server's report | `restore-backup <name>` |

- **The listing is `restore-backup` without a name,** as on the home server, so the commands match `klenba-server admin`.
- **`--check` and a restore print the comparison** with the `compare` that `import` already prints. They end with the home server's words: when the backup was taken, and that every computer that synced since must sign out and in again.
- **A backup that does not open** answers 400: `cannot be read with this key, or was altered or renamed`. A missing one answers 404.

### D5. Restoring runs the import on the Worker

- **Order:** open the backup, then ask every object first, then import:
  1. The Accounts object, and each namespace in the backup, says what its import would do, without writing: import, already there, or refuse.
  2. Any refusal refuses the restore, before anything is written.
  3. Then the accounts are imported, and each namespace, by the import code the routes already use.
- **The import calls gain a dry run** that answers that decision. Their rule is unchanged.
- **A restore stopped halfway can be run again.** What was written is "already there", as for the move.
- **After the restore,** the route answers the backup's expected report and the server's, for the client to compare.

### D6. An empty Worker: delete it, and deploy it again

```text
 klenba admin restore-backup                     (pick one: the newest, usually)
 klenba admin restore-backup <name> --check      (opens on the Worker; changes nothing)
 npx wrangler delete                             (the Worker, its objects and domain go)
 npx wrangler deploy                             (fresh objects; the domain from wrangler.toml)
 npx wrangler secret put KLENBA_ADMIN_TOKEN      (from the password manager)
 npx wrangler secret put KLENBA_BACKUP_KEY       (from the password manager)
 klenba admin restore-backup <name>              (asks for the admin token: the keychain's
                                                  was forgotten by the 401 of the gap)
 on every computer: klenba logout, klenba login
```

- **Deleting the Worker also deletes its objects,** so no old object can sweep the bucket under the new ones' chunks. The bucket, with its chunks and backups, is not the Worker's, and stays.
- **The check comes before the delete,** so a backup that does not open is found while the data is still there.
- **This is documented** in `docs/server.md`, beside the home server's restore.
- **To be confirmed in the drill (7.2):** that `wrangler delete` removes the objects, and that the next deploy starts with empty ones.

### D7. Tests

- **`klenba-core`:** the moved format tests, plus version 2 and the refusals between versions.
- **`klenba-worker`, natively:** the due rule, retention, and no key meaning nothing.
- **`klenba-worker` under Miniflare,** in `tests/backup.rs`:
  - the test key is in `tests/miniflare.mjs`;
  - test routes run the hourly check on an instance's clock, and read or put a raw bucket object;
  - the client's own `klenba admin` code is used throughout.

  The cases:
  - the first check stores one; a check 23 hours later stores none; one after 25 hours stores one;
  - an eighth leaves 7, and a home-server backup planted under the instance's prefix is still there;
  - a stored backup, opened with the test key, holds the instance's export, and its bytes contain no username;
  - a home `TestServer`'s export is sealed as a version 2 backup and planted. `--check` says what it holds and changes nothing. `restore-backup` into an empty instance agrees with it, the device's token works, and the end says to sign out and in;
  - a restore into an instance with a user, and a backup sealed with another key, are both refused, changing nothing.

## Risks / Trade-offs

- **[A restore deletes what the Worker holds]** → It is for data that is lost or broken. `--check` comes first. Mistakes in files are `klenba history` and `klenba restore`'s.
- **[`wrangler delete` might keep the objects]** → The drill (7.2) checks it on the throwaway deployment. If they stay, a restore would be refused as not empty, changing nothing, and the steps need another way to an empty Worker.
- **[Up to a day lost]** → As at home. `klenba admin backup` before anything risky.
- **[Cron Triggers can run late, or twice]** → The due rule only looks at the newest backup. A second run within the hour finds a fresh one, and does nothing.
- **[The key lives on Cloudflare]** → As at home, where the server held it. Anyone who can read the Worker's secrets can already read its live data.
- **[One bucket holds the chunks and the backups]** → As at home: losing the bucket loses both. Out of scope.

## Migration Plan

1. Deploy, which adds the hourly cron trigger. The owner sets `KLENBA_BACKUP_KEY` from the password manager.
2. `klenba admin backup` takes the first backup at once. `restore-backup` lists it, and `restore-backup <name> --check` opens it on the Worker.
3. A restore drill on the throwaway `cloudtest` deployment: data, a backup, delete, deploy, restore, check. Then it is deleted.

Rollback: deploying the previous version removes the cron trigger and routes. The backups stay in the bucket.
