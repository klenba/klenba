Status: needs-triage

# Proposal

## Why

Getting files back is klenba's strongest feature and its clumsiest to use: `klenba history`
and `klenba restore` need the exact path, the version number or a time copied from an
earlier listing, and a second command to act on it. A terminal UI lets a person look
through their folder's past, see what a restore would do, and do it. There is no web UI
(the server cannot read names or content), so the client is where this belongs.

## What Changes

- New `klenba tui` command: a full-screen terminal UI over the account's history.
  - **History browser:** walk the folder as it was over time, including deleted files and
    folders. A file shows its versions; a folder shows its changes by minute.
  - **Restore:** from a file version or a folder change, show what the restore will do (the
    words `klenba restore` shows), ask, and run it.
  - **Status and devices:** a read-only view of the account, this computer, the other
    computers and the background sync.
- Restore from the TUI is `klenba restore`: same plan, same confirmation, same sync before
  and after, nothing deleted or moved.
- The TUI changes nothing except through a confirmed restore.
- Not in this change: conflicts, skipped and stashed items, storage use by folder, and
  changing settings, devices or the password.

## Capabilities

### New Capabilities
- `client-tui`: the `klenba tui` command: starting, browsing history, restoring, and the
  status and devices view.

### Modified Capabilities

None. `client-history` keeps its contract; the TUI reuses it.

## Impact

- `crates/klenba-client`: a `tui` module, a `Tui` command in `main.rs`, and new
  dependencies `ratatui` and `crossterm` (reviewed with `cargo deny`; `klenba-core`'s
  dependency policy is unaffected).
- `history`: a pure function listing the names ever inside a folder.
- `docs/client.md`: a section on the TUI. The doc tests run its commands, so the section
  needs care about a command that wants a terminal.
- No server, protocol or format change; no Worker redeploy.
