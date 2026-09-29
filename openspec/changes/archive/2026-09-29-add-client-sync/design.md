# Design

## Context

See proposal.md for motivation. What already exists:

- **`klenba-core`**: chunking, chunk IDs and encryption, name validation, normalization and tags, and entry metadata with the kind check.
- **The server**: the changes feed, commits with per-operation conflicts, and write-once chunks, all through the `klenba-client` `api` module.
- **The client**: it can already unlock a signed-in device's master key from its key store (`account::session`) and fetch the bundle, which gives the namespace key.

Constraints from earlier decisions:

- The server keeps every committed revision, so nothing the engine sends is lost there. There is no restore command yet.
- Conflicts become conflicted copies beside the original; edits beat deletes.
- Deletion guard rails are mandatory.
- Linux and macOS, with a native macOS runner in CI.
- One-shot only. Watching and the daemon are `add-background-sync`.

## Goals / Non-Goals

**Goals:**
- Every decision made by one pure function over three trees, so the rules can be tested exhaustively without disks or servers.
- A run can stop at any instant and the next run finishes the job without losing or duplicating anything.
- No path from "the folder looks empty" to "delete everything on the server".

**Non-Goals:**
- Watching the folder, a daemon, service installation (`add-background-sync`).
- History, restore and trash (`add-history-restore`).
- Selective sync, custom ignore files, parallel transfers, bandwidth limits.
- Syncing symbolic links, extended attributes or permissions other than the executable bit.

## Decisions

### D1. Shape: a pure planner between two effectful edges

```
  klenba-client::sync
    state     state.db: the synced tree, the remote tree, the cursor (sqlx, SQLite)
    pull      changes feed -> remote tree (decrypt metadata, check kind)
    scan      folder -> local snapshot (stat; chunk-hash only when needed)
    plan      fn plan(local, synced, remote) -> Vec<Action>        <- pure
    guard     deletion rules over the plan                         <- pure
    apply     executes actions against disk + server, updating `synced` per action
    report    counts and warnings
```

`plan` and `guard` take plain data and return plain data. They are where every rule in `client-sync` and `sync-safety` lives, and they are tested with table-driven and randomized tests: generate three trees, plan, apply the plan to an in-memory model, check invariants. The edges (`scan`, `apply`) are tested against a real temporary folder and a real server.

Alternative considered: deciding while walking the disk, as simpler tools do. It interleaves I/O with decisions and makes the conflict rules untestable in isolation.

### D2. The state database

`state.db` lives in the data directory (next to the key file, outside the synced folder):

```
  synced   entry_id PK | parent_id | name | kind | rev | size | mtime_ns | exec
           | chunks (ids + lengths, CBOR) | inode
  remote   entry_id PK | parent_id | name | kind | rev | deleted | size | mtime_ns
           | exec | chunks
  meta     key/value: cursor, folder, state format version, device id
```

- `synced` is the last state both sides agreed on, one row per entry. `remote` is the server's latest state as pulled.
- Names are stored decrypted. The same names are visible in the folder anyway, and decrypting on every run would be wasteful.
- sqlx with SQLite is already a reviewed dependency (the server uses it). Transactions keep `synced` consistent with what `apply` actually did.
- The database is tied to one account and device. Logout deletes it.

### D3. Pull

`GET /changes?since=cursor`, page by page, into `remote`, in one database transaction per page. Each entry's metadata is decrypted with `decrypt_for_entry`, which enforces the plaintext-kind check. An entry that fails decryption or the kind check is recorded as unreadable and skipped with a warning. It is never applied, since it may have been tampered with. The cursor advances only with the transaction that stored its page.

### D4. Scan and change detection

The scanner walks the folder (not following links) and records each item's path, kind, size, `mtime_ns`, inode and executable bit.

An entry is **unchanged** if its size, mtime and inode match its `synced` row. Only files whose size or mtime differ, and new files that might match remote content, are chunked (streaming, bounded memory) to get their chunk IDs. That keeps a no-op run over a large folder to one `stat` per file.

**Busy files:** after chunking, the file is stat'ed again. If size or mtime moved, it is still being written: it is left out of this run and reported, and the next run picks it up.

### D5. Identity: paths on disk, entry IDs on the server

The synced tree gives every known entry a path, built by joining decrypted names from the root. Paths are compared in normalized form (NFC plus case folding, the same as name tags). A scanned item is matched to an entry in four passes, strongest evidence first:

1. same **path and inode**;
2. same **inode**, and unchanged (a file with the same size and mtime, or a folder): a local rename or move, even if something new now has the old path;
3. same **inode** alone: moved and edited, if nothing of its kind spelled the same is at the old path now (a file replaced in place keeps its name), other than items already matched to other entries;
4. same **path**, spelled the same (up to Unicode form): a file replaced in place.

An item matching none is **new**. A `synced` entry matching no item is **gone** locally. A new item in the same place (folder and normalized name) as a server entry that is not on disk is that entry: a first sync, or a run that stopped before recording its work. A name that differs from the synced one only in Unicode form (macOS reports some names decomposed) is not a rename; a change of case is.

### D6. The plan: three states per entry

```
  local vs synced     remote vs synced     action
  ---------------     ----------------     ------
  unchanged           unchanged            none
  changed/moved/gone  unchanged            upload: update / move / delete
  unchanged           changed/moved/gone   download: update / move / delete locally
  changed             changed              both edited: server's version stays as the
                                           server has it, local version (moved or not) ->
                                           conflicted copy where it is here (new entry)
  changed             deleted              edit wins: re-create on the server (new entry)
  gone                changed              edit wins: download again
  moved               moved                server's move wins; local edits, if any, kept
  new, no remote at   new remote at the    same chunk IDs: adopt (record as synced)
  that path           same path            different: local -> conflicted copy
```

- **Ordering:** a run carries out three phases. First the disk's moves, deletions and new items: everything that moves is stashed in its own slot under `.klenba/tmp`, deletions run deepest first, then folders, downloads of new files and stashed items are put in place, parents first. Then the commits. Then new content for files already in place. On the server, content goes first, folders before their contents and contents are deleted before their folders; moves that would collide or loop go through a temporary name (`.klenba-tmp-<id>`) in the same commit where possible. Both orders are computed by simulating the side's rules, so every step is valid when it runs.
- **New IDs from the merge** (a conflicted copy, an edited entry the server deleted, a folder recreated for new contents) are derived from the entry they come from, its synced revision and, for copies, the content. Planning the same situation again gives the same ID, so a run that stopped after committing one adopts it next time instead of making another.
- **Recording progress:** after each step, the entry's synced row is updated. For each of its position, data and mode, the row holds what the disk and the server now agree on, and where they do not agree yet, what it was at the last sync. A run stopped at any point leaves the next run exactly the changes still to carry out. Downloads run after the commits so that a file whose inode a download replaces is already recorded at the path it is found at.
- **Stopping safely at any point:** a few records are written *before* the rename they describe, since a rename keeps the inode:
  - an unstash records its progress ahead of its rename;
  - a create or download records the inode its new file will have, as a hint that identifies the file only (never its content), matched before anything else;
  - a stash records where the item came from and where it is going (the `stash` table), so the next run starts by putting it where it was going (creating only folders the plan itself was creating), else back where it came from, else back inside its folder wherever that went, in passes until nothing is left. If an item cannot be put anywhere, the run stops and says where it is, rather than let the folder look like it lost it.
  - When a local item is placed under another entry's ID (a conflicted copy, a recreated entry), the entry that recorded its inode stops claiming it: a conflict's server version forgets its row and is downloaded as new, an entry the item was mistaken for keeps its row without the inode, and an entry the item replaces carries the item's inode until the replacement is recorded.
  The planner tests stop randomized runs at every step, including between each of these records and its rename, and check that the next run converges with every written version kept, nothing duplicated and no conflict settled twice.
- **Uploads** are batched into commits of up to 1000 operations, in dependency order. Each revision's metadata is encrypted for the revision number the commit will produce (`base_rev + 1`, or 1 for a create).
- **A conflict result from the server** (another device won a race during this run) is not an error. The entry is re-pulled, and the local version becomes a conflicted copy by the same rule.

### D7. Conflicted copies

A conflicted copy is named `<stem> (conflicted copy, <device> <YYYY-MM-DD>)<extension>` in the same folder. If that name is also taken, ` 2`, ` 3` and so on is appended. It is an ordinary new entry, so it syncs everywhere. The device name comes from the config, and the date is local.

### D8. Deletion guard rails

The guard counts the deletions in the plan, both local deletions sent to the server and server deletions applied locally, against the number of entries in `synced`.

- It stops the run when deletions are **more than 25**, or **at least 5 and more than 20%**.
- At a terminal it lists up to 20 of them and asks `Delete these N files and folders? [y/N]`. Otherwise it stops with a message naming `--allow-deletes`.
- **A missing or unreadable folder is always refused.** This includes a folder that exists but is empty while `synced` has entries and the folder's device or inode changed since the last run, which is the unmounted-drive case. There is no override.

### D9. The folder on disk

- **Location:** `~/Klenba` by default, created on first sync. `klenba folder <path>` sets another before the first sync. Changing it later is refused (moving a synced folder is a future feature).
- **`.klenba/`** at the folder root holds temporary downloads, on the same filesystem so renames are atomic. It is never synced.
- **Ignored:** `.DS_Store`, `._*`, `*.swp`, `~$*`, `Thumbs.db`, `desktop.ini`, `.klenba/`.
- **Skipped with a warning:** names that fail `naming::validate`, symbolic links, sockets, devices and FIFOs.
- **Downloads:** chunks fetched, decrypted and verified (the chunk ID is re-derived), written to `.klenba/tmp/<random>`, fsynced, then renamed over the destination. Then the mtime and executable bit are set.
- **Case-insensitive filesystems** (macOS by default) need no detection: the planner compares names in normalized form (case-folded) on every filesystem, so two items whose names differ only in case never share a folder. A download whose normalized name matches a different local item becomes a conflicted copy instead of overwriting it, on Linux too. Renames that only change case go through the stash in `.klenba/tmp`. Nothing is ever renamed or written over an item the scan did not see: a destination that exists when a step runs is left alone and the step is retried next run.

### D10. Commands and output

`klenba sync [--allow-deletes]` and `klenba folder [<path>]`. The report is a short summary ("3 uploaded, 1 downloaded, 1 conflicted copy: …, 2 skipped: …") followed by each warning on its own line. The exit code is non-zero if anything was skipped for an error (not for ignored files), so scripts notice.

### D11. macOS runner

A Forgejo runner in host mode on the project owner's M1 Mac, labelled `macos-arm64`, runs a `test-macos` job: `cargo test --workspace` with the Mac's own rustup toolchain. `docs/ci-macos-runner.md` covers installing and registering the runner, running it as a launchd service, and the Rust setup. The sync tests that exercise case-insensitivity and decomposed names run on both platforms. Tests that need a keychain skip themselves on a headless runner, as they already do on Linux CI.

### D12. Logout

`klenba logout` also deletes `state.db` and `.klenba/`, never the synced files. After signing in again, the next sync is a first sync: identical content is adopted by chunk ID, so nothing is re-uploaded or duplicated.

## Risks / Trade-offs

- [The planner makes a wrong decision on real data] → All decisions live in one pure function with table-driven and randomized tests. The server keeps every revision. The first real tests should use copies of the files.
- [Inode reuse: a file is deleted and a new one gets the old inode] → An inode match also requires the old path to be gone and the kind to match. A wrong guess is a move plus an edit, and both versions stay on the server.
- [Filesystems with unstable inodes (some network mounts)] → Rename detection falls back to delete plus create. The content is deduplicated, so there is no re-upload; only history continuity is lost.
- [A clock skewed on one device] → mtimes are only compared against the same device's own records, never across devices. Conflicts are decided by revisions, not times.
- [A crash between a step and recording it] → The next run sees the change it made as already agreed (the same-content rule), or finds the item by path or inode, or adopts the committed entry by its derived ID. The planner tests stop randomized runs at every step and check that the next run ends in the same state.
- [The guard rails annoy someone genuinely clearing a folder] → A single `y` or `--allow-deletes`. The friction is deliberate.
- [The macOS runner is not registered yet] → The `test-macos` job waits for it. Stage (a) is not complete until the job is green.

## Migration Plan

Nothing to migrate: this is the first sync client. `state.db` carries a format version so later changes can migrate it forward.

## Open Questions

- Exact report wording, settled in the binary tests.
