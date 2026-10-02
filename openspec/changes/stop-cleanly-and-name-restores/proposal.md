# Proposal

## Why

Two small faults turned up during the move to Cloudflare, on 2026-10-02:

- **`klenba-server` ignores SIGTERM.** It stops only on Ctrl-C, so `docker stop` waits 10 seconds and then kills it (exit 137). SQLite survives that, but a stop should be a stop. Even on Ctrl-C, a `wait` in flight can hold the stop open for up to 90 seconds.
- **`klenba restore` does not say what it will bring back.** Its plan shows counts: "1 file brought back, 1 newer file left alone". The owner could not tell which file a restore would bring back without running it.

## What Changes

- **The home server stops cleanly on SIGTERM, as on Ctrl-C.**
  - It stops taking requests, answers each `wait` in flight at once as if its timeout had passed, lets other requests finish, and exits with success.
  - `docker stop` then returns within its 10-second grace, without a kill.
- **A restore's plan names what it changes.**
  - It names the files and folders it brings back, and the files it puts back to an earlier version: up to 10 of each kind, then how many more.
  - Newer files left alone stay a count, since nothing happens to them.
  - The counts, the paths it cannot restore, and the question stay as they are.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `server-admin`: the server stops cleanly when asked to, on SIGTERM as on Ctrl-C.
- `client-history`: a restore's plan names the paths it brings back and puts back.

## Impact

- `crates/klenba-server`:
  - `main.rs` stops on SIGTERM too;
  - `serve` ends `wait`s in flight when it stops;
  - a test sends the binary SIGTERM.
- `crates/klenba-client`: the restore plan's summary keeps the paths, and `describe` names them.
- `docs/server.md`: one line, that `docker stop` stops the server cleanly.
- The Worker: nothing. Cloudflare stops it.
