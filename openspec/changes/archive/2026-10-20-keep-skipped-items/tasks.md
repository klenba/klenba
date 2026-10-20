# Tasks

## 1. Failing tests first

- [x] 1.1 Add tests to `crates/klenba-client/tests/sync_run.rs` for the `sync-safety` scenarios that run anywhere, root included: a synced file replaced by a symbolic link; a synced folder of 3 files replaced by a link, with no confirmation asked; a synced file renamed to `notes:v2.txt`. Each checks the server and the other computer still have the entry. Verify they fail today, each planning a deletion, and record which assertion failed.

  Done 2026-10-20: `a_synced_file_replaced_by_a_link_is_kept`, `a_synced_folder_replaced_by_a_link_is_kept` and `a_synced_file_renamed_to_a_forbidden_name_is_kept` each failed at `deleted_there == 0`, planning 1, 4 (the folder and its 3 files) and 1 deletions.

## 2. The scan reports what identifies a skipped item

- [x] 2.1 Give `Skipped` the item's path components and inode (design D1), and check names after `symlink_metadata`, so a forbidden name keeps its inode. Verify `scan.rs` unit tests: a link, a FIFO and `notes:v2.txt` each carry their path and inode, and the invalid Unicode name carries none.

  The test uses a Unix socket rather than a FIFO for the special file: both are skipped as `Special`, and the standard library creates a socket without another dependency.

  Changed after CI run 816: `Skipped` carries the fingerprint, not only the inode, and only a skipped name is matched by it, needing the same size and modification time for a file. In CI a new link reused a just-deleted file's inode and was taken for it. `a_link_with_a_deleted_entrys_inode_holds_nothing` covers it.
- [x] 2.2 Make a subfolder that cannot be listed a skipped item, `Unreadable`, leaving nothing below it in `items`, while the sync folder's own failure stays an error. Verify a `scan.rs` unit test with a `0000` folder beside a readable file: the folder is skipped, the file scanned, and the root still refused when unreadable. As root the test returns early, saying why.
- [x] 2.3 Have `scan_and_read` pass the planner its skipped items, and the files whose contents could not be read separately from busy files (D2). Verify the existing `sync_run` tests and `a_file_still_being_written_waits_for_a_later_run` pass unchanged.

## 3. The planner holds skipped entries

- [x] 3.1 Add `plan::held` (D2): by normalized path, by inode for an entry no scanned item claimed, closed over everything below a held folder. Verify unit tests in `plan/tests.rs`: path match; inode match for a rename to a forbidden name; no inode match for an entry a scanned item claimed; the closure below a held folder.
- [x] 3.2 Make held entries stand at their synced state locally and on the server, with ancestors deleted on the server standing at theirs too, and `Progress::record` writing nothing for them (D3). Verify unit tests in `plan/tests.rs` for each held case: no step and no record; a remote edit, move and deletion not applied; a remote deletion of the parent folder not applied; a held entry not counted in the deletions. Also verify the 1.1 tests now pass, and all existing `plan` tests pass unchanged.
- [x] 3.3 Add `sync_run.rs` tests for the remaining scenarios: a held file edited on another computer is left alone; readable again after that edit, it downloads with no conflicted copy; edited here while held, both versions are kept; a folder deleted elsewhere around a held file stays until the file is readable; an unlistable folder holds its 2 files while a new file beside it uploads. The permission-based ones return early as root. Verify they pass locally as a normal user.

  Done 2026-10-20, with one addition to the design (D2): an unchanged synced file is never opened, so `chmod 000` alone left it unprotected. `run` now tries to open each synced file the plan would replace or delete, holds any it cannot, and plans again. The permission tests ran as uid 1000, none skipped.

## 4. Reporting and docs

- [x] 4.1 Append `; the server keeps its last synced version` to a held item's reason (D4). Verify a `sync_run.rs` test: one held link and one new link give two report lines, and `--skipped` lists both.
- [x] 4.2 Update `docs/client.md` "What is not synced": files that cannot be read, folders that cannot be listed, and that something synced before is kept on the server and on other computers while skipped. Verify `cargo test -p klenba-client --test client_doc` passes.

## 5. Integration

- [x] 5.1 Run CI's checks locally (`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, both wasm32 checks), push, and verify every CI job passes on the pushed commit.

  Done 2026-10-20: CI run 817 on 03d208a passed every job, after run 816 failed on the inode reuse noted under 2.1.
- [x] 5.2 (Owner) After releasing a version with this change, and running `klenba start` on this computer:
  1. `echo test > ~/Klenba/held-test.txt`, and wait until `klenba status` says it synced.
  2. `rm ~/Klenba/held-test.txt && ln -s /etc/hostname ~/Klenba/held-test.txt`, then `klenba sync`.
  3. Verify `klenba status` shows `held-test.txt: not synced, symbolic links are not synced; the server keeps its last synced version`, and `klenba history ~/Klenba/held-test.txt` still shows it, not deleted.
  4. `rm ~/Klenba/held-test.txt` to clean up.

  Done 2026-10-20 on 0.1.5 (54319fd): `klenba sync` printed `Everything is up to date.` and `held-test.txt: not synced, symbolic links are not synced; the server keeps its last synced version`, and `klenba status` listed the same line, so the run planned no deletion. `klenba history` refused the path as outside the folder: it followed the link to `/etc/hostname`. Fixed in `history::show::below_folder`, which now resolves links only above the last name.
