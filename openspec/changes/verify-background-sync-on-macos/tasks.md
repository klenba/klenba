# Tasks

## 1. Retry when the network changes

- [x] 1.1 `Machine::network_changed(now)`: while offline and idle, due now (or at the server's `Retry-After` if later); while offline and running, another cycle wanted; while online, nothing. The backoff count is not reset. Verify machine tests with the fake clock for all three, and for `Retry-After`.
- [x] 1.2 A `Network` source of the computer's addresses, real (`if-addrs`) and scripted for tests, and the driver reading it every 2 seconds while offline, feeding a change to the machine. A failed reading is no change. Verify a `daemon_run` test: offline against an unreachable server at full backoff, the scripted addresses change and the server becomes reachable, and the daemon syncs within a few seconds.
- [x] 1.3 `docs/client.md`: what the daemon does when the network comes back. Verify the workspace tests, clippy on Linux and the macOS CI job.

## 2. Record and CI

- [x] 2.1 Push, and verify all four CI jobs pass on the last pushed commit.

## 3. On the owner's Mac

- [x] 3.1 Install the new client on the Mac, signed in to `api.klenba.app`. Run `klenba start`: the app bundle is built and the launch agent runs. Record here.

  Done 2026-10-02: the owner built and installed the client on the Mac, signed in to `api.klenba.app` and started the background sync; they report it syncing. `klenba devices` from Linux lists the Mac as `MacBookPro.localdomain` (cb1f3098), last seen 23:18, and no stale device from before the move.
- [x] 3.2 A file added on the Mac reaches Linux, and one added on Linux reaches the Mac, with no manual sync. Record here.

  Done 2026-10-02: the owner reports files going both ways. Mac to Linux, seen here: the Mac's background sync uploaded about 800 MB of the owner's files, and the Linux daemon downloaded them as they landed, in batches from 790 to 952 files between 23:27 and 23:31, with no conflict or error; Linux's `~/Klenba` reached 767 MB and the account 2.0 GiB.
- [ ] 3.3 After a log out and log in, and after a reboot, `klenba status` shows the daemon running and synced. Record here.
- [ ] 3.4 After sleep and wake, a change made on Linux during sleep arrives within a minute. Record here.
- [ ] 3.5 With Wi-Fi off, `klenba status` shows offline; turning it on, the daemon syncs within seconds, not a minute. Record here.
- [ ] 3.6 `klenba stop`: no daemon runs, and the launch agent and app bundle are gone. Record here.
