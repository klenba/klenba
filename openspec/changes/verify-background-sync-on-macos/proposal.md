# Proposal

## Why

`add-background-sync` was checked end to end on Linux, but not on the Mac, so the Mac checks were split off into this change. Two things have changed since this change was parked:

- The server moved to Cloudflare at `api.klenba.app`. It is on the internet, not the home network, so macOS's Local Network privacy no longer applies to the owner's sync. The terminal prompt that did not take effect, and moving between the home network and elsewhere, need no more work here. The detection of a blocked local network stays, for anyone syncing with a home server.
- One problem from the Linux check is still open, on both platforms. When the network comes back after the daemon went offline, it can wait out its backoff, up to a minute, before it notices.

## What Changes

- **Retry when the network changes.** While the daemon is offline, a change in the computer's network addresses (one added, removed or changed on any interface) starts a retry within a few seconds, rather than waiting out the backoff. The daemon notices it by reading the addresses every 2 seconds, only while offline, the same way on Linux and macOS. While the daemon is online, a network change starts nothing.
- **The background sync, checked on a real Mac** against `api.klenba.app`, and recorded here:
  - `klenba start` builds the app bundle and starts the launch agent;
  - changes reach the server and come back, both ways;
  - the daemon runs again after a log out and after a reboot;
  - it syncs again after sleep and wake;
  - turning Wi-Fi off and on retries at once;
  - `klenba stop` stops it and removes what `start` installed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `background-sync`: while offline, a change in the computer's network makes the daemon retry at once, as a change in the folder already does.

## Impact

- `crates/klenba-client/src/daemon/`:
  - a source of the computer's addresses, read every 2 seconds while offline;
  - the state machine (`machine.rs`) takes network changes as an input, and retries on one only while offline.
- One new dependency of the client, `if-addrs`, which reads the interface addresses on Linux and macOS. Its only dependency there, `libc`, is already in the tree.
- `docs/client.md`: what the daemon does when the network returns.
- The owner's Mac, for the checks.
