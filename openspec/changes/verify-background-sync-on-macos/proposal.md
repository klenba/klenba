# Proposal

## Why

`add-background-sync` was checked end to end on Linux, but not on the Mac, so the Mac checks were split off into this change. Two things have changed since this change was parked:

- The server moved to Cloudflare at `api.klenba.app`. It is on the internet, not the home network, so macOS's Local Network privacy no longer applies to the owner's sync. The terminal prompt that did not take effect, and moving between the home network and elsewhere, need no more work here. The detection of a blocked local network stays, for anyone syncing with a home server.
- One problem from the Linux check is still open, on both platforms. When the network comes back after the daemon went offline, it can wait out its backoff, up to a minute, before it notices.

## What Changes

- **Retry when the network changes.** While the daemon is offline, a change in the computer's network starts a retry at once, rather than waiting out the backoff. A change means an interface coming up or going down, or an address being added or removed. On Linux the daemon learns of it from the kernel's routing socket (netlink). On macOS it learns of it from the system's network path monitor. Where neither can be used, the backoff alone retries, as now. While the daemon is online, a network change starts nothing.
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
  - a source of network changes beside the folder watcher and the commit waiter: netlink on Linux, the network path monitor on macOS;
  - the state machine (`machine.rs`) takes network changes as an input, and retries on one only while offline.
- Possibly new dependencies for the two platform interfaces. Each needs an entry in the dependency review that `klenba-core/tests/dependency_policy.rs` checks.
- `docs/client.md`: what the daemon does when the network returns.
- The owner's Mac, for the checks.
