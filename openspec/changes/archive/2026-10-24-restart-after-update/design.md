# Design

## Context

How the daemon runs today:
- `klenba start` writes a systemd user unit whose `ExecStart=` is the path `klenba start` ran from (`std::env::current_exe()`), with `Restart=on-failure` and `RestartSec=10` (`daemon/service.rs`).
- The daemon reports its build's commit in `status.json`, and `klenba status` says when it differs from the command's own.
- `daemon::run` returns an `Exit`: `Shutdown` or `SignedOut`. Signed out ends with success, so systemd does not restart it.
- Its run loop already checks one thing every few seconds outside the state machine: the network addresses, while offline.
- `daemon_run.rs` runs `daemon::run` inside the test process, and `binary.rs` runs the real binary as `klenba daemon`.

Package managers install a new file and rename it over the old path, so the path then names a new file while the daemon still runs the old one. [Likely] This is true of pacman, dpkg, rpm and `cargo install`.

On macOS, the launch agent runs a copy of klenba inside an app bundle, which `klenba start` makes, so that Local Network privacy has an app to list. An update installs elsewhere and never replaces that copy.

## Goals / Non-Goals

**Goals:**
- The switch needs nothing from the service manager or the package. One mechanism covers all three package formats, `cargo install`, and a daemon started by hand.
- A bad or unchanged replacement never stops a working daemon.

**Non-Goals:**
- **macOS.** Updating the app bundle's copy would mean copying the new program into the bundle from the daemon itself. That is more than this change, and macOS work is parked.
- **A program moved elsewhere.** If an update installs klenba at a different path, `klenba start` is still needed, as `docs/client.md` says. This change covers only a new file at the same path.
- **Linuxbrew.** It installs each version into a directory of its own, so its program never changes in place.

## Decisions

### D1. Replace the process, rather than exit for systemd to restart it

When the switch is due, `daemon::run` returns `Exit::Updated { program }`. The `daemon` command in `main.rs` then executes the program in its own place (`CommandExt::exec`), with the same arguments (`std::env::args_os()`) and the environment it inherited.

Why this way:
- The process ID, the journal's output streams and the systemd unit all stay as they are.
- A daemon started by hand keeps running in its terminal.
- There is no 10 s gap.
- If the exec itself fails, the command fails with the reason (exit 1). systemd's `Restart=on-failure` then starts the unit's own program 10 s later. Under the service, a failed exec costs only a gap.

The exec happens in `main.rs`, not inside `daemon::run`, because `daemon_run.rs` calls `daemon::run` in the test process, and an exec there would replace the test runner. By the time `run` returns, everything it held has been dropped, the daemon lock and the folder watcher included. Rust also opens files close-on-exec, so nothing leaks into the new program.

Alternatives considered:
- **Exit with a new non-zero code, and let `Restart=on-failure` restart it.** This was the first idea. It was rejected because:
  - it adds a 10 s gap;
  - a daemon started by hand would simply stop;
  - it needs a new exit code in `docs/client.md`'s table, which a test keeps in step with the code, for something that is not an error;
  - a new program that crashes at start would loop every 10 s.
- **Restart from the packages' install scripts** (a pacman hook, deb postinst, rpm %post). Rejected because:
  - they run as root, while the service is per user, so each script would have to find and restart every user's service;
  - that means three scripts to keep;
  - none of them covers `cargo install`.
- **`Restart=always` in the unit.** Rejected because it would restart a signed-out daemon, which *Signed out* forbids, and it needs a `klenba start` to rewrite the unit anyway.

### D2. Notice the replacement by looking at the path every 2 seconds

At start, the daemon takes the path it runs from (`current_exe()`, as `klenba start` does) and records what the file there is: its device, inode, size and modification time. The run loop then looks at the path again every 2 seconds (`DaemonOptions::update_check`), beside the network check. Each look is one `stat`.

A different file, or the same file changed, is checked under D3. A missing path is not a change: an update can be part-way through, or klenba was removed, and in both cases the daemon keeps running.

The look only happens in the outer loop, between cycles. A replacement during a cycle is therefore noticed once the cycle ends, which is what *Updated during a sync* needs. The state machine needs no new input: its cycles already end before the loop looks again, and a cycle due at the same moment does not start, because the look comes before `machine.start`.

Alternatives considered:
- **Watching the program's directory.** `/usr/bin` changes for every package installed, and it would mean a second watcher, with the inotify limits the folder watcher already runs into.
- **Comparing with `/proc/self/exe`.** This is the same check with a Linux-only path, and it gains nothing over recording the file at start.

### D3. Switch only to a program that answers `--version` with another version

When the file at the path changes, the daemon runs it with `--version`:
- as a child process, with a 5 s timeout;
- reading the first line it prints;
- comparing that line with its own (`klenba <version> (<commit>)`, `main.rs`'s `VERSION`).

The outcomes:

| Outcome | What the daemon does |
|---|---|
| Another line starting `klenba ` | The switch is due. The daemon logs `klenba was updated to <line>; switching to it`, and returns `Exit::Updated`. |
| The same line | It records the new file, and does nothing else. |
| An error, a timeout, a failed exit, or a line not starting `klenba ` | It logs once that `<path>` was replaced by a program that does not run, with the reason, and records the file. |

Recording the file means each replacement is checked once, not every 2 seconds. A later replacement is checked again. The check, its timeout, and the reading of `--version` live in a module of their own (`daemon/program.rs`), so they can be tested with a stand-in program.

### D4. Linux only

By default, the daemon watches its own program only on Linux. On macOS it runs the app bundle's copy, which never changes (D2 would never fire), and its `current_exe()` names the bundle, not the installed program. Leaving macOS out by name keeps that from turning into a surprise later.

The check itself uses only Unix calls, so it compiles everywhere the client does. A program given in `DaemonOptions::program` is watched on any platform, which lets `daemon_run.rs` run the same tests on CI's macOS runner. The spec says so, and `docs/client.md` keeps telling macOS users to run `klenba start` after an update.

## Risks / Trade-offs

- **[A file written in place rather than replaced.]** `cp` onto a running program may fail ("text file busy"), or may write it part-way. → The size and modification time are part of the record, so a file written in place is noticed. A half-written one fails `--version`, which is logged. Writing it again changes the record, so it is checked again.
- **[A new file with the old one's inode, size and modification time.]** Some file systems reuse a deleted file's inode at once, and modification times are coarse, so a replacement of the same size could look like the same file. → The running program keeps its own inode in use, so no new file can get it while the daemon runs. CI's file system did reuse one in a test whose stand-in was deleted rather than running (run 828), and that test now moves it aside instead.
- **[A new version that runs `--version` but fails at start.]** → Under the service, the command fails and systemd restarts the unit, which runs the same new program: the same outcome as at the next login today. By hand, the command fails and says why.
- **[The new process logs again what the old one had logged.]** For example, a folder full of links is logged once more after each switch, because the new process does not know what the old one said. → This is the same as any restart today, and it happens once per update.
- **[A switch drops the daemon's memory of its state.]** That includes the offline backoff and a pause waiting for confirmation. → The new process runs a cycle at once, and reaches the same state from what the folder and the server say.

## Migration Plan

- Nothing to migrate: no change to the service file, the status file or any format.
- A daemon from an earlier version has no check. After the update to the first version with this change, the owner runs `klenba start` once, and never again for updates on Linux.
- To roll back, install the earlier version. The running daemon switches to it as to any other version, and from then on behaves as before this change.
