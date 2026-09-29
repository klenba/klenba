# Tasks

## 1. Foundations

- [x] 1.1 Add sqlx with SQLite (already allowed in `deny.toml` through the server) to `klenba-client`; verify `cargo build --workspace` and `cargo deny check` pass
- [x] 1.2 Add the `folder` setting to the account config (default `~/Klenba`) and the `klenba folder [<path>]` command, refusing a change after the first sync; verify tests for the default, choosing a folder before the first sync, and refusal afterwards
- [x] 1.3 Add the sync state database (`synced`, `remote` and `meta` tables, embedded migrations, a format version) in the data directory, with helpers that update one entry per transaction; verify tests for creating, reopening and updating it

## 2. Pull and scan

- [x] 2.1 Implement pull: page through the changes feed into `remote`, decrypting with `decrypt_for_entry`, recording entries that fail decryption or the kind check as unreadable and never applying them, and advancing the cursor in the same transaction as each page; verify tests against a real server, including an entry committed with metadata that does not decrypt
- [x] 2.2 Implement the scanner: walk the folder without following links, recording path, kind, size, `mtime_ns`, inode and executable bit; silently ignore the default list and `.klenba`; skip invalid names, symbolic links, sockets, devices and FIFOs with a reason; verify tests on temporary folders for each case
- [x] 2.3 Implement change detection: files whose size, mtime and inode match `synced` are unchanged and never read; others are chunked (streaming) for their chunk IDs; a file whose size or mtime changes while it is read is marked busy; verify tests, including one that counts file reads to prove unchanged files are not opened

## 3. The planner (pure)

- [x] 3.1 Implement identity matching between the local snapshot and `synced`: by normalized path (NFC plus case folding), then by inode and kind for moves; verify table tests for moves, a decomposed-name match, and inode reuse at a still-occupied path
- [x] 3.2 Implement the decision table (upload, download, move and delete each way; both edited; edit versus delete both ways; both moved; first-sync adoption by chunk IDs or a conflicted copy) with safe ordering (folders before contents, contents deleted before folders, temporary names for colliding or looping moves); verify one table-driven test per row of design D6
- [x] 3.3 Implement conflicted copy naming (`<stem> (conflicted copy, <device> <date>)<ext>`, then ` 2`, ` 3`); verify tests for extensions, dotfiles, folders and taken names
- [x] 3.4 Implement the deletion guard (more than 25, or at least 5 and over 20%, counted in both directions) and the folder checks (missing, unreadable, or empty with a changed device or inode while `synced` has entries); verify table tests at and around each threshold and for each folder case
- [x] 3.5 Add randomized tests: generate synced, local and remote trees from random edit histories, plan, apply to an in-memory model, and check that both sides converge and that every version written on either side survives as a file or a conflicted copy; verify they pass over thousands of seeds

## 4. Applying the plan

- [x] 4.1 Implement downloads: fetch, decrypt and verify chunks, write to `.klenba/tmp`, fsync, rename into place, set mtime and executable bit, then record progress; never write over an item the scan did not see (colliding names are already conflicted copies in the plan, on every filesystem); verify tests, including an interrupted download leaving no partial file
- [x] 4.2 Implement uploads: chunk, encrypt, check missing chunks, upload, and commit in dependency-ordered batches of up to 1000 with metadata encrypted for the resulting revision, recording each successful operation as synced; on a conflict result, re-pull the entry and keep the local version as a conflicted copy; verify tests against a real server
- [x] 4.3 Implement the `klenba sync` command: unlock, pull, scan, plan, guard (list and `[y/N]` at a terminal, `--allow-deletes` otherwise), apply, and report with counts and one line per conflict or skip, exiting non-zero when anything was skipped for an error; verify binary tests for each path
- [x] 4.4 Make runs crash-safe and verify it: tests that stop a run after N actions (including right after a commit is accepted but before it is recorded) and check that the next run completes with exactly one entry per file and no duplicate or conflicted copies
- [x] 4.5 Extend logout to delete the sync state database and the folder's `.klenba` directory, leaving the synced files untouched; verify the new client-account scenario

## 5. End to end

- [x] 5.1 Add two-computer integration tests over a real server for every `client-sync`, `sync-safety` and `sync-folder` scenario that involves more than one side: converging folders, a rename recorded as a move, both edited, edit versus delete in both directions, first-sync adoption, deletions from another device stopped in a script, empty folders, junk ignored, and busy files synced later; verify they pass under `cargo test --workspace`
- [x] 5.2 Add binary tests running `klenba folder` and `klenba sync` on two `KLENBA_HOME`s: a full round trip, a conflict, a mass deletion refused without `--allow-deletes` and applied with it, and a missing folder refused; verify they pass

## 6. macOS and documentation

- [x] 6.1 Write `docs/ci-macos-runner.md`: installing forgejo-runner with Homebrew, the newer registration flow (`daemon --url --uuid --token-url --label`, token in a file), running it as a root LaunchDaemon because macOS Local Network privacy blocks agents and user daemons, giving it its own `HOME`, `CARGO_HOME` and `RUSTUP_HOME` under `/var/forgejo-runner`, and restricting who can trigger jobs; verify it matches the working setup on the project owner's Mac
- [x] 6.2 Add macOS-specific tests (decomposed names from disk, a download colliding case-insensitively, a case-only rename) that run only on macOS and are skipped elsewhere; verify they run in the macOS job
- [x] 6.3 Add a `test-macos` CI job on `runs-on: macos-arm64` running `cargo test --workspace` with the runner's toolchain; verify a pushed commit shows it green on the forge alongside the Linux jobs
- [x] 6.4 Add syncing to `docs/client.md` (choosing the folder, running a sync, conflicted copies, the deletion guard rails, and what is skipped or ignored); verify the documentation test still finds every command in `klenba --help`
