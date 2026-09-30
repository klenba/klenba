# Proposal

## Why

`add-background-sync` was checked end to end on Linux, but not on the Mac. There, a `klenba` run from a terminal got a local network prompt that did not take effect when allowed. That left the app bundle's own check unfinished, and the project owner uses Linux more, so the Mac checks were split off into this change. The Linux check also turned up a slow recovery: after the network comes back, the daemon can wait up to a minute before it notices.

## What Changes

- **The Mac checks from `add-background-sync`**, observed on a real Mac and recorded here:
  - `klenba start` builds the app bundle, and macOS asks for local network access naming klenba;
  - before access is allowed, `klenba status` says macOS is blocking it and names the setting;
  - once allowed, the daemon syncs with a server on the LAN;
  - changes both ways, a log out and a reboot, and `klenba stop`, as on Linux;
  - sleep and wake;
  - moving between the home network and elsewhere, which needs the server reachable from outside the home.
- **`klenba` run from a terminal on the Mac.** Find out why allowing the prompt did not take effect, and why the new System Settings entry was not listed as klenba. Then fix it, or document what to do.
- **Retry when the network comes back.** When the daemon is offline, a change of network (an interface coming up, a new address) starts a cycle straight away instead of waiting out the backoff. This applies on Linux and macOS.

## Capabilities

### New Capabilities

None.

### Modified Capabilities
- `background-sync`: an unreachable server is also retried as soon as the computer's network changes, not only on the backoff schedule.

## Impact

- `crates/klenba-client/src/daemon/`: a network-change source for the machine, alongside the watcher and the waiter (netlink on Linux; the system's network path monitor on macOS).
- Possibly the macOS service code and `docs/client.md`, depending on what the terminal investigation finds.
- The project owner's Mac, and a route in to the server from outside the home network.
