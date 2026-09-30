# Proposal

## Why

klenba can now sync a folder correctly, but only when someone runs `klenba sync`. A folder that is only in agreement when you remember to type a command is not what people expect from "Dropbox, self-hosted". This change runs the same sync engine in the background, so changes on either side arrive within seconds, while the correctness rules from `add-client-sync` stay exactly as they are.

## What Changes

- **`klenba daemon`** runs in the foreground and syncs continuously. Each cycle is the existing sync run, unchanged. A cycle starts when:
  - the folder changes (a file watcher, debounced: after 2 seconds without further changes, at most 30 seconds after the first);
  - the server reports a commit in the account's namespace (the existing long-poll `POST /v1/wait`);
  - 10 minutes have passed, or the computer has woken from sleep (a full scan in case the watcher missed something).
- **`klenba start` / `klenba stop`** install and remove a per-user service that runs `klenba daemon` at login: a systemd user unit on Linux, a launchd agent on macOS. It runs in the user's session, so the keychain works as it does for `klenba sync`.
- **Pausing instead of guessing.** When a cycle cannot go ahead, the daemon pauses with a reason and keeps checking:
  - a run that would delete many entries waits for `klenba sync --allow-deletes`;
  - a missing or unmounted folder waits until it is back;
  - a revoked device stops the daemon until the user signs in again;
  - an unreachable server is retried with backoff (1 to 60 seconds, honouring `Retry-After`), sooner if the folder changes. This covers a laptop moving between its home network and elsewhere.
- **One sync at a time.** The daemon and `klenba sync` never apply plans to the folder at the same time. `klenba sync` waits for a running cycle to finish, then runs its own.
- **`klenba status`** also shows whether the daemon is running, the time of the last successful sync, and why it is paused, if it is.
- **Logs:** one line per cycle that changed something, and every pause and error. On Linux they go to the journal; on macOS to `~/Library/Logs/klenba/`, kept to a small size.
- **macOS local network access.** macOS blocks background processes from reaching servers on the local network unless the user has granted permission, as it did for this project's CI runner. The change starts with a test of whether a plain launchd agent can be granted it. If it cannot, `klenba start` installs the daemon inside a small `klenba.app` bundle that macOS can ask for, and remember, the permission.
- **Logout** also stops and removes the background service.
- Not in this change: desktop notifications, a menu bar icon, scanning only the changed part of the folder, more than one folder.

## Capabilities

### New Capabilities
- `background-sync`: the daemon (what starts a cycle, pausing and its reasons, backoff), `klenba start` and `klenba stop`, the daemon's status and logs, and local network access on macOS.

### Modified Capabilities
- `client-sync`: only one sync run at a time; `klenba sync` waits for a daemon cycle in progress.
- `client-account`: `klenba status` includes the daemon's state; `klenba logout` also stops and removes the background service.

## Impact

- `klenba-client` gains a daemon module (triggers, a cycle loop around the existing `sync::run`, pause handling, locks, a status file), the `daemon`, `start` and `stop` commands, and service files for systemd and launchd.
- New dependency: `notify` for inotify on Linux and FSEvents on macOS. It is CC0, which `deny.toml` already allows; its dependencies are reviewed with `cargo deny` like any other.
- No server, protocol or format changes: the daemon uses `POST /v1/wait` and the other `/v1` endpoints as they are.
- Possibly a `klenba.app` bundle for macOS, depending on the local network test, produced by `klenba start` from the installed binary.
- `docs/client.md` gains running in the background.
