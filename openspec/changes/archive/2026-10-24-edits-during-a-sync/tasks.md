# Tasks

## 1. Failing tests first

- [x] 1.1 In `sync_run.rs`, pull the by-hand plan and apply of `a_file_changed_before_its_upload_waits_for_the_next_sync` out into a helper, which scans, reads, plans and applies one computer's folder, running a given edit between `plan` and `apply`. Move that test onto it, and verify that it still passes. Then add three tests on the helper, each ending with the other computer syncing and reading the file:
  - *Written just after it was found*: a new empty `new.txt`, written with text between plan and apply;
  - *Edited after the scan, with nothing to do*: a synced `notes.txt`, edited between plan and apply;
  - *Content the server already has*: a new `copy.txt` with the same text as a synced file, edited between plan and apply.

  Each must expect the edit to reach the other computer after one more sync. Verify that all three fail on the current code, and record how.

  Done 2026-10-23. The helper, `sync_by_hand`, also pulls first, which the moved test did not need. The moved test still passes. The three new ones fail at their last line, with the other computer holding what the run read: `""`, `"the same text"` and `"first version"`. The first is run 825's failure.
- [x] 1.2 Add `Applier::after_action` (D2): an optional callback, run by `tick()` after each action, given the action's number. Set it to `None` wherever an `Applier` is built (`run.rs`, and the tests). Verify that the whole `klenba-client` suite still passes. Then add two tests that use it, with the helper from 1.1:
  - *Edited after its upload*: a new `up.txt` whose chunks the server lacks, rewritten by the hook at the action after its commit;
  - *Edited just after a download*: `down.txt`, new on the other computer, rewritten by the hook at the action after its rename.

  Verify that both fail on the current code, and record how.

  Done 2026-10-23. The callback is `Box<dyn FnMut(usize) + Send + Sync + 'a>`. Because it can borrow, a test must drop its `Applier` before `state.close()`; two tests now do. With the five new tests skipped, the whole `klenba-client` suite passes. Both new tests fail at their last line, with the other computer holding `"uploaded first"` and `"from the laptop"`. In each, the edit lands at action 1: the commit, and the download's rename.

## 2. The fix

- [x] 2.1 Carry each entry's fingerprint in `Progress` (D1):
  - start from `Plan::local`;
  - have `about_to_place` take the temporary file's whole fingerprint, not only its inode, and set it for the entry once the file is in place;
  - have `Applier::record`, and the unstash step, pass the carried fingerprint for a file and `stat` only for a folder;
  - update the comment in `agreed()` and on `Progress::record` to say where the fingerprint comes from.

  Verify that the five tests from 1.1 and 1.2 pass, and that `cargo test -p klenba-client` passes, `plan/tests.rs` included.

  Done 2026-10-23. `Applier::recorded` picks the fingerprint: the carried one for a file, `stat` for a folder. `record` and the unstash step both use it. `about_to_place` now returns the temporary file's fingerprint, and the step passes it to `Progress::placed` once the rename succeeds. All 32 `sync_run.rs` tests pass, the five new ones included. So does the whole `klenba-client` suite, with clippy clean.
- [x] 2.2 Run `a_manual_sync_takes_its_turn_with_the_daemon`, which failed in CI run 825, 20 times pinned to one CPU (`taskset -c 0`). Verify that it passes 20 out of 20, and record the result.

  Done 2026-10-23: 20 out of 20 passed, in 0.25 s to 0.80 s each. That is weak evidence on its own, because the test failed only once in CI before the fix. The five tests from 1.1 and 1.2 are what show the fix.

## 3. Version 0.1.6

- [x] 3.1 Set `version = "0.1.6"` in the workspace `Cargo.toml`, and let a build update `Cargo.lock`, as `54319fd` did for 0.1.5. Verify that `cargo pkgid -p klenba-client` ends in `0.1.6`, that `klenba --version` prints `klenba 0.1.6 (…)`, and that `cargo test -p klenba-client --test client_doc` passes, since `docs/client.md` already names 0.1.6 as the first version that switches by itself.

  Done 2026-10-23: the same two files changed as in `54319fd`. `cargo pkgid` gives `…#0.1.6`, `klenba --version` gives `klenba 0.1.6 (…)`, and `client_doc` passes.

## 4. Integration

- [x] 4.1 Run CI's checks locally (the pre-push hook), push, and verify that every CI job passes on the pushed commit, macOS included.

  Done 2026-10-23. Run 835 on 4bc6b0a passed every job that runs without a tag. It took three more commits after 956d287: `ctutils` 0.4.5 for RUSTSEC-2026-0385, published today, which failed `check` in runs 831–833 (67bbbe8); the program tests' timeout raised to the daemon's 5 s, after a flake on the Mac in run 834 (2b6222d); and cargo-deny added to the pre-push hook (4bc6b0a). `image` failed once, on a new runner without the Docker socket, and passed when re-run once that runner was fixed. On macOS, the five new tests ran and passed.
- [x] 4.2 (Owner) Release 0.1.6, which carries this change and restart-after-update. Then follow restart-after-update's task 4.2.

  Released 2026-10-23 as v0.1.6 (5a68e3b): run 837 passed every job, and the live Worker reports 5a68e3b. Installed here, with `klenba start` run once. What is left is restart-after-update's 4.2, steps 2 to 4, at 0.1.7.
  Those were done 2026-10-24 at 0.1.7 (see restart-after-update's task 4.2).
