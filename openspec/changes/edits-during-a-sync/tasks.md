# Tasks

## 1. Failing tests first

- [ ] 1.1 In `sync_run.rs`, pull the by-hand plan and apply of `a_file_changed_before_its_upload_waits_for_the_next_sync` out into a helper, which scans, reads, plans and applies one computer's folder, running a given edit between `plan` and `apply`. Move that test onto it, and verify that it still passes. Then add three tests on the helper, each ending with the other computer syncing and reading the file:
  - *Written just after it was found*: a new empty `new.txt`, written with text between plan and apply;
  - *Edited after the scan, with nothing to do*: a synced `notes.txt`, edited between plan and apply;
  - *Content the server already has*: a new `copy.txt` with the same text as a synced file, edited between plan and apply.

  Each must expect the edit to reach the other computer after one more sync. Verify that all three fail on the current code, and record how.
- [ ] 1.2 Add `Applier::after_action` (D2): an optional callback, run by `tick()` after each action, given the action's number. Set it to `None` wherever an `Applier` is built (`run.rs`, and the tests). Verify that the whole `klenba-client` suite still passes. Then add two tests that use it, with the helper from 1.1:
  - *Edited after its upload*: a new `up.txt` whose chunks the server lacks, rewritten by the hook at the action after its commit;
  - *Edited just after a download*: `down.txt`, new on the other computer, rewritten by the hook at the action after its rename.

  Verify that both fail on the current code, and record how.

## 2. The fix

- [ ] 2.1 Carry each entry's fingerprint in `Progress` (D1):
  - start from `Plan::local`;
  - have `about_to_place` take the temporary file's whole fingerprint, not only its inode, and set it for the entry once the file is in place;
  - have `Applier::record`, and the unstash step, pass the carried fingerprint for a file and `stat` only for a folder;
  - update the comment in `agreed()` and on `Progress::record` to say where the fingerprint comes from.

  Verify that the five tests from 1.1 and 1.2 pass, and that `cargo test -p klenba-client` passes, `plan/tests.rs` included.
- [ ] 2.2 Run `a_manual_sync_takes_its_turn_with_the_daemon`, which failed in CI run 825, 20 times pinned to one CPU (`taskset -c 0`). Verify that it passes 20 out of 20, and record the result.

## 3. Version 0.1.6

- [ ] 3.1 Set `version = "0.1.6"` in the workspace `Cargo.toml`, and let a build update `Cargo.lock`, as `54319fd` did for 0.1.5. Verify that `cargo pkgid -p klenba-client` ends in `0.1.6`, that `klenba --version` prints `klenba 0.1.6 (…)`, and that `cargo test -p klenba-client --test client_doc` passes, since `docs/client.md` already names 0.1.6 as the first version that switches by itself.

## 4. Integration

- [ ] 4.1 Run CI's checks locally (the pre-push hook), push, and verify that every CI job passes on the pushed commit, macOS included.
- [ ] 4.2 (Owner) Release 0.1.6, which carries this change and restart-after-update. Then follow restart-after-update's task 4.2.
