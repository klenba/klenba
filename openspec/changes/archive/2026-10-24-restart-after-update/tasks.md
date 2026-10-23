# Tasks

## 1. Failing tests first

- [x] 1.1 Add the tests for `daemon/program.rs` (D2, D3) before the module exists. Each uses a stand-in program in a temporary directory: a shell script whose `--version` prints a given line, and which appends to a file each time it runs. The cases:
  - unchanged: nothing;
  - renamed over with another version: the switch, with that line;
  - the same version: nothing, and not run again at the next look;
  - a file without the execute bit, a script that exits 1, one that sleeps past the timeout, and one that prints `hello`: each "does not run", reported once, then not again until the file changes again;
  - the path missing: nothing.

  Verify that they fail to build or fail, and record which.

  Done 2026-10-23: they failed to build, with `Program`, `Checked` and the module's imports not found (14 errors). The stand-in that hangs runs `exec sleep 30`, so that killing it leaves no `sleep` behind.

## 2. The check

- [x] 2.1 Write `daemon/program.rs`, Linux only (D4):
  - record the path's device, inode, size and modification time at start;
  - `check()` answers nothing, switch to `<line>`, or does not run (`<reason>`);
  - `--version` runs with a 5 s timeout, and its first line is compared with `VERSION`, which moves from `main.rs` to where both can use it.

  Verify that the 1.1 tests pass.
- [x] 2.2 Call the check from `daemon::run`'s outer loop every `DaemonOptions::update_check` (default 2 s), before `machine.start`. The program is `DaemonOptions::program`: by default `current_exe()` at start, and in tests the stand-in.
  - Switch due: log `klenba was updated to <line>; switching to it`, and return `Exit::Updated { program }`.
  - Does not run: log the line, once.

  Verify with `daemon_run.rs` tests:
  - replaced while idle, `run` returns `Exit::Updated` within 10 s, and the log has the line;
  - replaced while a cycle uploads 200 files (status `Syncing` when the stand-in is renamed over), it returns only after the server has every file;
  - reinstalled with the same version, or replaced by one that does not run, it keeps syncing: a file added afterwards still reaches the server, and the log has the one line, or nothing.

  Done 2026-10-23, with these differences:
  - The during-a-sync test writes 500 files, as `many_files_are_uploaded_in_a_few_cycles` does, so that the status reliably reads `Syncing` when the stand-in is renamed over.
  - It checks that the cycle under way ended before the switch: its `Synced:` line is logged before the switch's, the status is `Idle`, and its upload reached the server. Every file need not have arrived, because the switch can come before a follow-up cycle, which the new program then runs.
  - `program.rs` compiles on every Unix, and only Linux watches the running program by default (D4).

  All 15 `daemon_run.rs` tests pass, and the two update tests passed 10 runs out of 10.
- [x] 2.3 In `main.rs`, on `Exit::Updated`, exec the program with `std::env::args_os().skip(1)`, failing with the reason if the exec returns (D1). Verify with a `binary.rs` test:
  - copy the built `klenba` into a temporary directory, and run `daemon` from the copy;
  - rename over the copy a script that prints another version for `--version`, and otherwise writes a marker file and execs the built `klenba` with its arguments;
  - check that the marker appears, that the process ID is the same, and that a change from the other computer still arrives.

  Done 2026-10-23: `the_daemon_switches_to_an_update` (Linux only) failed first with "it ended", since the daemon logged the switch and then exited with nothing in its place. With the exec it passes, and the whole `binary.rs` suite passed 5 runs out of 5.

## 3. Docs

- [x] 3.1 Rewrite `docs/client.md`, "After updating or moving klenba":
  - on Linux, an update in place reaches the background sync within seconds, once any sync in progress ends, and its log says so (`journalctl --user -u klenba`);
  - a klenba from before this version needs `klenba start` once;
  - moving klenba, and macOS, still need `klenba start`.

  Verify that `cargo test -p klenba-client --test client_doc` passes.

  Done 2026-10-23. The docs name 0.1.6 as the first version that switches by itself, so the release with this change must be 0.1.6.

## 4. Integration

- [x] 4.1 Run CI's checks locally (the pre-push hook), push, and verify that every CI job passes on the pushed commit.
  - Run 830 on cc6841a passed every job. On macOS, the program tests and the four `daemon_run.rs` update tests all ran and passed, after a rerun: the first attempt failed before any test, when the Mac runner's DNS lookup timed out for 13 minutes. It took three fixes to get there: the advisory update (run 827), moving the stand-in aside rather than deleting it (run 828), and 60 s for the update-during-a-sync test (run 829).
- [x] 4.2 (Owner) Release a version with this change. Then, on this computer:
  1. `sudo pacman -Syu`, then `klenba start`. This is the last time, because the 0.1.5 daemon cannot switch by itself.
  2. With the **next** release after it, `sudo pacman -Syu` only, without `klenba start`.
  3. Within 10 seconds, `klenba status` should show no line saying the background sync runs a different klenba.
  4. `journalctl --user -u klenba -n 20` should show `klenba was updated to klenba <new version> (<commit>); switching to it`.

  Paste both outputs.

  Step 1 done 2026-10-23: 0.1.6 (5a68e3b) released, `sudo pacman -Syu` then `klenba start` at 23:07. The unit runs `/usr/bin/klenba daemon`, the path pacman replaces. `klenba status` shows the background sync idle, with no line about a different klenba. Steps 2 to 4 wait for 0.1.7.

  Steps 2 to 4 done 2026-10-24: 0.1.7 (f25401e), a release with no other change, installed with `sudo pacman -Syu` only. At 00:00:55 the daemon logged `klenba was updated to klenba 0.1.7 (f25401e); switching to it`, then `klenba daemon started`, from the same process (PID 1579396, started 23:07:47, `NRestarts=0`). `klenba status` showed `this klenba f25401e, server f25401e`, with no line about a different klenba, and the sync was idle within a minute.
