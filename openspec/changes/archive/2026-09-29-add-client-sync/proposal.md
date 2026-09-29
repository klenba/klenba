# Proposal

## Why

klenba can create accounts and sign devices in, but it cannot yet move a single file. This change adds the sync engine, which is the heart of the product and where sync tools lose people's data. It is deliberately a **one-shot** `klenba sync`: run it, it brings the folder and the server into agreement, and it exits. That puts all the correctness-critical logic (deciding what changed where, conflicts, deletions, crash recovery) in front of real tests between a Linux machine and a Mac as early as possible. Running it automatically in the background is the next change, `add-background-sync`.

## What Changes

- **`klenba sync`** brings the local folder and the server into agreement, in one run:
  1. unlock the keys from the key store;
  2. pull the server's changes since the last run;
  3. scan the folder;
  4. compare each entry's local state, last synced state and server state, and plan the actions;
  5. check the plan against the deletion guard rails;
  6. apply it;
  7. report what happened.

  A run is idempotent and crash-safe: an interrupted run is completed by the next one.
- **Local sync state**: a SQLite database beside the configuration. It holds the last-synced tree, the latest server tree, and the cursor. The folder itself holds only the user's files, plus a hidden `.klenba` directory for downloads in progress.
- **Conflicts never lose data**:
  - when both sides edited a file, the version that reached the server first keeps the name, and the other becomes a conflicted copy beside it;
  - an edit beats a delete;
  - when both sides renamed an entry, the server's rename wins;
  - on a first sync, identical content already present on both sides is recognized and adopted rather than duplicated.
- **Deletion guard rails.** A missing or unreadable folder is never synced. A run that would delete more than 25 entries, or at least 5 entries and more than 20% of them, in either direction, stops and asks first: `[y/N]` at a terminal, or `--allow-deletes` in scripts.
- **Folder handling.** `~/Klenba` by default, and `klenba folder <path>` to choose another before the first sync.
  - Renames are detected by inode.
  - Files that change while being read are skipped until the next run.
  - Names that cannot exist on every platform, symbolic links and special files are skipped with a warning.
  - A fixed list of system junk files is ignored.
  - Downloads are written atomically, preserving the modification time and the executable bit.
  - Names are compared in normalized form, so decomposed Unicode names and case-insensitive filesystems on macOS behave.
- **macOS in CI**: a Forgejo runner on an Apple Silicon Mac runs the whole test suite natively, alongside Linux, with a setup guide for the runner.

## Capabilities

### New Capabilities
- `client-sync`: the `klenba sync` run, how local, synced and server state are compared, the actions and conflict outcomes, crash safety, and the report.
- `sync-safety`: the deletion guard rails and the refusal to sync a missing or unreadable folder.
- `sync-folder`: choosing the folder, what is synced and skipped (ignored names, invalid names, links, busy files), rename detection, atomic downloads, and name normalization on disk.

### Modified Capabilities
- `client-account`: logout also removes this computer's sync state (never the synced files themselves).

## Impact

- `klenba-client` gains a `sync` module (state database, scanner, planner, applier), the `sync` and `folder` commands, and SQLite through sqlx, which the server already uses and `cargo deny` already reviewed.
- No server, protocol or format changes: the engine uses the existing `/v1` endpoints and `klenba-core` as they are.
- CI gains a `test-macos` job on a runner labelled `macos-arm64`, which the project owner registers on their Mac; `docs/` gains the runner setup guide, and `docs/client.md` gains syncing.
- Deleted and overwritten data stays on the server (every revision is kept), but there is no restore command until `add-history-restore`.
