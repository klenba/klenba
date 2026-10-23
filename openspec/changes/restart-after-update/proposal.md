# Proposal

Status: ready-for-agent

## Why

On Linux, updating klenba does not update the background sync. The daemon keeps running the old program until the next login, or until the owner runs `klenba start` again. `klenba status` then reports the mismatch, and every release ends with the owner remembering to run that command, which is the annoyance this change removes.

## What Changes

- **The daemon notices that its program was replaced.** It remembers which file it was started from. When an update installs a new file at that path, the daemon notices within seconds.
- **It runs the new program in its place, once idle.** A sync in progress finishes first. The daemon then replaces itself with the new program in the same process:
  - the same arguments and environment;
  - no gap while systemd restarts it;
  - it works the same when `klenba daemon` was started by hand.
- **Only a new version that runs counts.** Before switching, the daemon runs the new file's `--version`:
  - the same version, after a reinstall, changes nothing;
  - a file that does not run leaves the old daemon running, with one line in its log saying why.
- **The log says so** when the daemon switches to a new version, naming it.
- **`docs/client.md` changes** where it says an update reaches the service only at the next login.
- **Not on macOS.** There the service runs its own copy of klenba, which an update never replaces, so `klenba start` is still needed after an update. The docs keep saying so.
- **Once more by hand.** A daemon from before this change cannot notice anything. After the update to the first version with this change, the owner runs `klenba start` one last time.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `background-sync`: a new requirement, *Updates take effect*: on Linux, a daemon whose program is replaced by a new version switches to it once idle, without a restart by hand.

## Impact

- `crates/klenba-client/src/daemon/`:
  - a check of the program the daemon was started from, in its run loop between cycles, so that the switch waits for a running cycle;
  - a new way for `daemon::run` to end, `Exit::Updated`.
- `crates/klenba-client/src/main.rs`: on `Exit::Updated`, the `daemon` command runs the new program in its own place.
- Tests:
  - the state machine's unit tests;
  - the program check, with a stand-in program in a temporary directory;
  - `daemon_run.rs`;
  - a `binary.rs` test that replaces the program under a running daemon.
- `docs/client.md`, "After updating or moving klenba".
- No change to the service file, the server, the protocol or the formats. No exit code is added.
