# Design

## Context

`add-client-sync` built a sync run that is idempotent and safe to stop at any point: `sync::run::sync` opens the session, keys and state database, then for up to three rounds recovers stashes, pulls, scans, plans, checks the guard rails, applies and reports. Every correctness rule lives in that run. The server already offers `POST /v1/wait` (return when a namespace's sequence passes a cursor, 50 s default timeout, 90 s cap), which nothing uses yet.

So this change does not touch deciding what to do. It decides **when** to run, **what to do when a run cannot go ahead**, and **how the daemon lives on the machine**. See proposal.md for why.

Constraints that shape it:
- The keys live in the user's keychain (macOS Keychain, Secret Service on Linux) or a key file. Only a process in the user's session can reach the keychain, so the daemon runs as the user, never as root.
- macOS blocks background processes from reaching local-network addresses without the user's permission (Local Network privacy). The project's CI runner hit this as a launchd agent. The Mac will reach the server over the LAN at home and a public address elsewhere.
- Rust 1.98: `std::fs::File::lock` / `try_lock` (advisory locks) are stable, so no locking crate is needed.

## Goals / Non-Goals

**Goals:**
- Changes on either side reach the other within seconds while the daemon runs, with no user action.
- A daemon that cannot proceed says why in `klenba status` and the logs, and never guesses.
- The daemon and `klenba sync` can be used interchangeably and never apply at the same time.
- Correctness stays in the existing run: the daemon calls it and nothing else changes the folder.

**Non-Goals:**
- Scanning only what the watcher reported. Each cycle still scans the whole folder. That costs one `stat` per file and reads none unchanged, which is fine for tens of thousands of files.
- Notifications, a menu bar icon, several folders or accounts, Windows.
- Signing with an Apple Developer ID. Ad-hoc signing only; see Risks.

## Decisions

### D1. Shape: a trigger loop around the existing run

```
   watcher (notify) ---events--> [debounce 2s quiet, 30s max] --+
   waiter  (/v1/wait) --namespace advanced--------------------+  |
   timer   (every 10 min; wake from sleep) ------------------+ |  |
   backoff timer (after an error) ------------------------+  | |  |
                                                          v  v v  v
                                                      +-------------+
                              +-----------------------|   trigger   |
                              |                       +-------------+
                              v
           take sync.lock -> one cycle = sync::run (unchanged) -> release
                              |
               +--------------+---------------+----------------+
               v              v               v                v
             idle          paused          offline          stopped
         (last sync ok)  (needs you)    (backing off)    (signed out)
               |              |               |                |
           status.json and a log line on every change of state
```

A trigger that arrives during a cycle is remembered, and one more cycle runs straight after. Triggers never queue up more than one cycle. The run is refactored so the daemon keeps the session, the keys and the state database open across cycles, instead of reopening them. Its behaviour is unchanged, and `klenba sync` calls the same code.

Alternative considered: letting watcher events decide what to scan. It is faster on huge folders but adds a second source of truth that can miss events. Deferred until someone needs it.

### D2. What starts a cycle

- **Watcher:** the `notify` crate watches the folder recursively (inotify on Linux, FSEvents on macOS). Events under `.klenba` are ignored. A cycle starts after 2 seconds with no further events, or 30 seconds after the first, whichever comes first, so a large copy does not start a cycle per file. The cycle's own downloads cause events too; they lead to at most one more cycle, which finds nothing to do.
- **Waiter:** a task loops on `wait({namespace: cursor}, 50 s)`, using the cursor from the last completed pull, kept in memory. A non-empty answer triggers a cycle; an empty one (timeout) loops. After a manual `klenba sync` the in-memory cursor is behind, so the next wait returns at once and triggers a harmless cycle.
- **Timer:** a full cycle every 10 minutes as a safety net for missed events. Also after sleep: once a minute the loop compares wall-clock time with monotonic time, and a jump of more than a minute means the machine slept, so it cycles.
- **On start:** one cycle straight away.

### D3. Errors become states

The run's errors get distinct kinds so the daemon can tell them apart. The CLI's messages do not change.

| What happened | State | Leaves it when |
|---|---|---|
| Guard: too many deletions | paused: "would delete N files and folders; run `klenba sync --allow-deletes`" | a later cycle's plan no longer needs confirmation (the user ran `klenba sync --allow-deletes`, or restored the files) |
| Folder missing, unreadable or unmounted | paused: the folder check's message | the folder check passes; checked every 30 seconds, since there is nothing to watch |
| Server unreachable, 5xx, throttled | offline: "retrying" | a cycle succeeds; backoff 1, 2, 4 ... 60 seconds, `Retry-After` honoured, any watcher event retries at once |
| Keys unavailable (keychain locked, Secret Service not running yet) | offline: "waiting for the keychain" | backoff as above |
| 401 from the server: device revoked or signed out | stopped: "this computer was signed out; sign in again and run `klenba start`" | the daemon exits (status 0, so the service does not restart it) |
| Anything else (disk full, permission denied) | offline: the error | backoff capped at 60 seconds |

Items skipped for an error (invalid names, links) are not a pause. The daemon stays idle, and `klenba status` lists them from the last report.

### D4. One run at a time: two advisory locks

Both locks live in the data directory next to `state.db`. Advisory `flock` locks are released by the kernel when the holder dies, so a crash never leaves a stale lock.
- `daemon.lock`: held exclusively for the daemon's lifetime. A second daemon exits with "already running", and `klenba status` knows a daemon is running when it can't take the lock.
- `sync.lock`: held exclusively for one cycle, by the daemon or by `klenba sync`. `klenba sync` blocks on it, saying "waiting for the background sync to finish" if that takes more than a second, then runs normally. SQLite handles the two processes sharing `state.db`, and the lock means they never write in the same cycle.

Alternative considered: a local socket for `klenba sync` to ask the daemon to run. It is more moving parts, and `--allow-deletes` would have to cross it. With the lock, the command just runs the cycle itself.

### D5. Status file

The daemon writes `status.json` in the data directory on every change of state, atomically (temp file and rename). It holds: the state and since when, the reason, the time of the last successful cycle, and the last report's lines about skipped items and conflicted copies. `klenba status` adds a "Background sync" section:
- **Running:** it shows the state, e.g. "idle, last synced 12:04", "paused since 12:10: …" or "offline since …: retrying".
- **Not running:** it says so, and suggests `klenba start` if the service is not installed.

A stale file from a daemon that died is ignored, because the lock tells whether one is running.

### D6. `klenba start` / `klenba stop`: per-user services

`klenba start` writes a service that runs `<the current klenba executable> daemon`, starts it, and makes it start at login. If `KLENBA_HOME` is set, it passes it on, so the daemon uses the same account. `klenba stop` stops the service and removes the file. Running `klenba start` twice replaces the service, which is how it picks up a klenba binary that has moved.

- **Linux:** `~/.config/systemd/user/klenba.service`:
  - `Restart=on-failure`, `RestartSec=10`;
  - enabled with `systemctl --user enable --now`;
  - logs to the journal (`journalctl --user -u klenba`).

  Without a systemd user session, `klenba start` fails and explains how to run `klenba daemon` another way. On a headless server with `--key-file`, the docs mention `loginctl enable-linger`, so the daemon runs without anyone logged in.
- **macOS:** `~/Library/LaunchAgents/klenba.daemon.plist`:
  - `RunAtLoad`;
  - `KeepAlive` = `{SuccessfulExit: false}`, so it restarts after a crash but not after it stops itself (D3);
  - loaded with `launchctl bootstrap gui/<uid>` and removed with `launchctl bootout`.

Alternative considered: documenting unit files for people to install by hand. It is easy to get the paths, the environment or the bundle subtly wrong (D7), so klenba does it.

### D7. macOS local network access: an app bundle

Tested first (task 1.1), on the project owner's Mac, with a server address on the LAN:

- **From Terminal**, the `klenba` binary reached the server.
- **Run by a plain launch agent** in the `gui/<uid>` domain, the same binary failed every minute with "cannot reach the server".
- **No prompt appeared**, and klenba never showed up under Privacy & Security → Local Network.

macOS silently keeps an unbundled program started by launchd off the local network, and gives the user no way to allow it. So on macOS, `klenba start` builds a minimal bundle at `~/Library/Application Support/klenba/klenba.app`:

- `Contents/MacOS/klenba`: a copy of the current executable;
- `Contents/Info.plist`: a bundle identifier (`klenba.daemon`, the launch agent's label), `LSUIElement` (no Dock icon) and `NSLocalNetworkUsageDescription`, which macOS shows when it asks;
- an ad-hoc signature (`codesign --force --sign -`);
- the launch agent runs the executable inside the bundle, with `AssociatedBundleIdentifiers` set so System Settings attributes it correctly.

The bundle is built beside the old one and swapped in only when complete, after the running agent is taken out. `klenba stop` removes it with the launch agent. Because the bundle holds a copy, `klenba start` has to run again after klenba is updated, and a new ad-hoc signature may make macOS ask again; the documentation says both.

The daemon also recognises the symptom and says what to do: "no route to host" to a private address while the Mac otherwise has network. The status becomes "macOS is blocking local network access: allow klenba in System Settings → Privacy & Security → Local Network". The manual check of both, the prompt and this status, moved to the follow-up change `verify-background-sync-on-macos`. It carries one more finding from the same Mac: `klenba` run from a terminal there got a local network prompt naming klenba itself, and allowing it did not take effect. Connections still failed, and the new entry in System Settings (34 items became 35) was not listed under klenba's name. The daemon's bundle is a separate identity, so this does not decide whether the bundle works.

### D8. Logs

- One line per cycle that changed something (the report's summary line), one per conflicted copy and skipped item, and one per change of state. Nothing for cycles with nothing to do.
- **Linux:** lines go to standard error, and systemd sends them to the journal.
- **macOS:** the daemon writes `~/Library/Logs/klenba/daemon.log` itself, rotated at 1 MB, keeping one previous file. The launch agent points standard error at `daemon.err` for anything that escapes, such as a panic.
- No logging framework: a small writer is enough, and the client has none today.

### D9. Watcher limits and failures

On Linux, inotify needs one watch per folder. If the per-user limit (`fs.inotify.max_user_watches`) is too low, the daemon falls back to a full cycle every minute. `klenba status` notes this and how to raise the limit. A watcher error or dropped events cause a cycle, as does the folder coming back after a missing-folder pause, which also sets up the watcher again.

### D10. Testing

- **Daemon logic:** a state machine over plain data (triggers in, cycles and states out) with a fake clock. Table tests cover debounce, backoff, wake detection, each error-to-state mapping, and a trigger during a cycle.
- **In-process integration tests** (two computers and a real test server; the daemon runs as a task):
  - a change on A reaches B's folder with no manual sync;
  - B's daemon pauses on a mass deletion from A, and resumes after `klenba sync --allow-deletes`;
  - it goes offline while the server is stopped and recovers when it restarts;
  - `klenba sync` waits for a cycle in progress;
  - a second daemon refuses to start;
  - a revoked device stops the daemon.
- **Service files:** generated contents checked by unit tests.
- **Manual checks:** `klenba start` and `klenba stop` on real machines, with a manual checklist in the tasks. CI has no systemd user session in its container, and the Mac runner is a root LaunchDaemon, not a user session.

## Risks / Trade-offs

- [macOS forgets the local network permission when the binary changes, since an ad-hoc signature changes with every build] → `klenba start` after an update rebuilds the bundle, and macOS asks again. The status message says what to do. A Developer ID signature would fix it for good, later.
- [A daemon paused on deletions goes unnoticed] → `klenba status` and the logs say so. Accepted for now; notifications are a later change.
- [FSEvents coalesces and delays events; inotify can overflow] → Events only trigger a full scan. The 10-minute safety net catches anything missed.
- [The klenba binary moves (for example a package manager upgrade)] → The service fails to start; `klenba start` again fixes it, and the docs say so.
- [Keychain locked or Secret Service not up at login] → Treated as offline, with backoff, not as a failure.
- [Two machines both running daemons against the same folder (a folder on a network share)] → Out of scope; each computer syncs its own local folder.

## Migration Plan

Nothing to migrate: the daemon is opt-in (`klenba start`), and `klenba sync` keeps working without it. `klenba stop` removes everything the change installs. `klenba logout` calls it too.

## Open Questions

- Retrying as soon as the network comes back. After a reboot on Linux, the daemon started before the network, and the doubling backoff left it offline for 27 s after the network came up; with the 60 s cap, a change of network can take up to a minute to notice. Listening for network changes would cut this to seconds. It is noted for `verify-background-sync-on-macos`, where moving between networks is checked.
- Fine-tuning of the debounce (2 s / 30 s), safety-net (10 min) and backoff (60 s cap) intervals after real use. They are constants in one place and do not affect the specs' shape.
