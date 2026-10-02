# Design

## Context

The daemon's state machine (`daemon/machine.rs`) is pure: the driver loop in `daemon/mod.rs` feeds it events and asks when the next cycle is due. Folder changes, commits seen on the server, and the clock are fed in today. While offline, a folder change already retries at once (`Machine::changed`). Otherwise retries follow the backoff, 1 second doubling to 60, and never sooner than a server's `Retry-After`.

## Goals / Non-Goals

**Goals:**
- A daemon that went offline notices the network coming back within seconds, on Linux and macOS.
- The checks from `add-background-sync` done on a real Mac.

**Non-Goals:**
- Telling a useful network change from any other, such as a VPN coming up or a captive portal. Any change of addresses retries once; a failed retry goes back to the backoff.
- Waking a daemon that is online. A change while online starts nothing: the next cycle finds out soon enough.

## Decisions

**Look at the addresses while offline, rather than subscribe to the system's events.** While the machine is offline, the driver reads the computer's interface addresses every 2 seconds, and compares them with the last reading. When they differ, it tells the machine. Reading them is one `getifaddrs` call, through the small cross-platform crate `if-addrs`, whose only dependency on Unix is `libc`, already in the tree. Nothing is read while online.

Alternative: subscribing to change events, from netlink's route socket on Linux and from `NWPathMonitor` or the SystemConfiguration dynamic store on macOS. That notices at once instead of within 2 seconds. But it needs two platform interfaces, each with its own crates or `unsafe` FFI, and macOS's needs a run loop on a thread of its own. It also needs a fallback anyway where neither works. Two seconds is close enough to at once for a person turning Wi-Fi back on, and the polling costs nothing measurable.

**The machine takes a `network_changed` event.**
- While offline and idle, the machine retries at once: it is due now, or when `Retry-After` allows if that is later.
- While offline with a cycle running, the machine marks another cycle as wanted, as a folder change does, so the address that arrived mid-retry is tried.
- While online, the machine ignores the event.

All of this is tested with the fake clock, as the other timing rules are.

**The address source is a trait.** The driver asks a `Network` for the current addresses. The real one calls `if-addrs`; tests supply a scripted one. A failed reading counts as no change, so a system that cannot list its addresses behaves as today.

## Risks / Trade-offs

- [Wi-Fi off and on again within 2 seconds, with the same address] → No change is seen; the backoff retries, as now.
- [A network flapping between addresses] → Each change retries once, at most every 2 seconds, and only while offline. A retry that fails puts the next one back on the backoff schedule, which is not reset.
- [`Retry-After` from a server asking for a pause] → Still honoured: a network change never retries sooner than the server asked.

## Migration Plan

None: a new client, installed as usual, restarted with `klenba start`.
