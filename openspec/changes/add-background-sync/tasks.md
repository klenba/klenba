# Tasks

## 1. macOS local network test

- [ ] 1.1 On the project owner's Mac, load a plain launch agent (`~/Library/LaunchAgents`, `gui/<uid>` domain) that runs `klenba sync` every minute against the server over the LAN, and record whether macOS prompts, lists klenba under Privacy & Security → Local Network, or fails with "no route to host"; verify the outcome, and whether the `klenba.app` bundle (task 4.3) is needed, is written into design D7

## 2. Foundations

- [x] 2.1 Give the sync run's failures distinct kinds (needs confirmation, folder check, offline with an optional retry-after, keys unavailable, signed out) without changing the CLI's messages, and let a long-lived caller keep the session, keys and state database open across runs; verify the existing test suite passes unchanged and new unit tests classify each failure
- [x] 2.2 Add `daemon.lock` (held for a daemon's lifetime) and `sync.lock` (held per run) in the data directory; `klenba sync` waits for `sync.lock`, saying it is waiting after a second; verify tests that a second holder of `daemon.lock` is refused and that a sync blocked on `sync.lock` runs once it is released
- [x] 2.3 Write the daemon's `status.json` atomically on every change of state, and add the "Background sync" section to `klenba status` (running or not, state, since, last successful sync, reason, skipped items; a stale file from a dead daemon ignored); verify tests for running, not running, paused, offline, stopped and a stale file, and the client-account Status scenarios
- [x] 2.4 Add the `notify` crate; verify `cargo build --workspace` and `cargo deny check` pass

## 3. The daemon

- [x] 3.1 Implement the daemon's decisions as a pure state machine over triggers and a clock: debounce (2 s quiet, 30 s maximum), the 10-minute timer, wake-from-sleep detection, one extra cycle for a trigger during a cycle, backoff (1 s doubling to 60 s, retry-after honoured, a folder change retrying at once), the 30-second folder recheck, and each failure kind's state; verify table tests with a fake clock for each rule
- [x] 3.2 Implement the folder watcher: recursive, ignoring `.klenba`, turning errors and dropped events into a cycle, falling back to a cycle every minute (with a note in the status) when the inotify watch limit is too low, and watching again when a missing folder returns; verify tests on temporary folders for events, `.klenba` being ignored, and the fallback
- [x] 3.3 Implement the waiter: long-poll `POST /v1/wait` with the cursor of the last pull, looping on timeouts and backing off on errors; verify tests against a test server that a commit from another device wakes it and that a timeout loops
- [x] 3.4 Implement `klenba daemon`: one cycle at start, the triggers, pausing, going offline, stopping with status 0 when signed out, and the logs (standard error on Linux; `~/Library/Logs/klenba/daemon.log` rotated at 1 MB on macOS; nothing for idle cycles); verify in-process tests with two computers and a real server for every `background-sync` scenario except starting, stopping and macOS local network access, and the `client-sync` "One sync at a time" scenarios
- [x] 3.5 Recognise macOS blocking local network access ("no route to host" to a private address) and put the setting to change in the status; verify unit tests of the recognition and the message

## 4. Starting and stopping

- [x] 4.1 Generate the service files: a systemd user unit (`Restart=on-failure`) and a launch agent (`RunAtLoad`, `KeepAlive` restarting only after a failure), running the current executable with `daemon` and passing `KLENBA_HOME` through when set; verify unit tests on the generated contents
- [x] 4.2 Implement `klenba start` and `klenba stop` with `systemctl --user` and `launchctl` in the user's `gui` domain: refusing when not signed in, replacing an existing service, and explaining how to run `klenba daemon` where no per-user service manager exists; verify unit tests with a fake command runner for each path
- [ ] 4.3 If task 1.1 found it necessary, make `klenba start` on macOS build `~/Library/Application Support/klenba/klenba.app` (the executable, an `Info.plist` with a bundle identifier, `LSUIElement` and `NSLocalNetworkUsageDescription`, an ad-hoc signature) and point the launch agent at it with `AssociatedBundleIdentifiers`; verify unit tests on the bundle's contents and a manual check on the Mac that macOS asks for local network access and the daemon then syncs over the LAN (or, if not necessary, record that in design D7 and tick this)
- [x] 4.4 Make `klenba logout` stop and remove the background service first; verify a test with the fake command runner and the client-account "Background sync stops" scenario

## 5. Documentation and end to end

- [x] 5.1 Add running in the background to `docs/client.md`: `klenba start` and `klenba stop`, what `klenba status` shows and how to clear each pause, where the logs are, macOS local network access, `loginctl enable-linger` for headless Linux, and running `klenba start` again after the klenba binary moves; verify the documentation test finds every command in `klenba --help`
- [ ] 5.2 Add binary tests: `klenba daemon` on one `KLENBA_HOME` picks up a change synced by `klenba sync` from another, and a second `klenba daemon` refuses to start; verify they pass under `cargo test --workspace` on both CI jobs
- [ ] 5.3 Check on real machines, with results recorded in the change: on Linux, `klenba start`, changes both ways, surviving a log out and back in, `klenba stop`; on the Mac, the same plus local network access, sleep and wake, and moving between networks; verify each item is observed working
