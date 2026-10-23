# Tasks

## 1. Failing tests first

- [ ] 1.1 Add the tests for `daemon/program.rs` (D2, D3) before the module exists. Each uses a stand-in program in a temporary directory: a shell script whose `--version` prints a given line, and which appends to a file each time it runs. The cases:
  - unchanged: nothing;
  - renamed over with another version: the switch, with that line;
  - the same version: nothing, and not run again at the next look;
  - a file without the execute bit, a script that exits 1, one that sleeps past the timeout, and one that prints `hello`: each "does not run", reported once, then not again until the file changes again;
  - the path missing: nothing.

  Verify that they fail to build or fail, and record which.

## 2. The check

- [ ] 2.1 Write `daemon/program.rs`, Linux only (D4):
  - record the path's device, inode, size and modification time at start;
  - `check()` answers nothing, switch to `<line>`, or does not run (`<reason>`);
  - `--version` runs with a 5 s timeout, and its first line is compared with `VERSION`, which moves from `main.rs` to where both can use it.

  Verify that the 1.1 tests pass.
- [ ] 2.2 Call the check from `daemon::run`'s outer loop every `DaemonOptions::update_check` (default 2 s), before `machine.start`. The program is `DaemonOptions::program`: by default `current_exe()` at start, and in tests the stand-in.
  - Switch due: log `klenba was updated to <line>; switching to it`, and return `Exit::Updated { program }`.
  - Does not run: log the line, once.

  Verify with `daemon_run.rs` tests:
  - replaced while idle, `run` returns `Exit::Updated` within 10 s, and the log has the line;
  - replaced while a cycle uploads 200 files (status `Syncing` when the stand-in is renamed over), it returns only after the server has every file;
  - reinstalled with the same version, or replaced by one that does not run, it keeps syncing: a file added afterwards still reaches the server, and the log has the one line, or nothing.
- [ ] 2.3 In `main.rs`, on `Exit::Updated`, exec the program with `std::env::args_os().skip(1)`, failing with the reason if the exec returns (D1). Verify with a `binary.rs` test:
  - copy the built `klenba` into a temporary directory, and run `daemon` from the copy;
  - rename over the copy a script that prints another version for `--version`, and otherwise writes a marker file and execs the built `klenba` with its arguments;
  - check that the marker appears, that the process ID is the same, and that a change from the other computer still arrives.

## 3. Docs

- [ ] 3.1 Rewrite `docs/client.md`, "After updating or moving klenba":
  - on Linux, an update in place reaches the background sync within seconds, once any sync in progress ends, and its log says so (`journalctl --user -u klenba`);
  - a klenba from before this version needs `klenba start` once;
  - moving klenba, and macOS, still need `klenba start`.

  Verify that `cargo test -p klenba-client --test client_doc` passes.

## 4. Integration

- [ ] 4.1 Run CI's checks locally (the pre-push hook), push, and verify that every CI job passes on the pushed commit.
- [ ] 4.2 (Owner) Release a version with this change. Then, on this computer:
  1. `sudo pacman -Syu`, then `klenba start`. This is the last time, because the 0.1.5 daemon cannot switch by itself.
  2. With the **next** release after it, `sudo pacman -Syu` only, without `klenba start`.
  3. Within 10 seconds, `klenba status` should show no line saying the background sync runs a different klenba.
  4. `journalctl --user -u klenba -n 20` should show `klenba was updated to klenba <new version> (<commit>); switching to it`.

  Paste both outputs.
