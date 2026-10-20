# Proposal

Status: ready-for-agent

## Why

A file or folder that was synced, and that the scan later skips, syncs as a deletion: the server deletes it, and so does every other computer. The scan leaves skipped items out of what the folder holds. So the planner sees a synced entry that is no longer there, which is exactly what a deletion looks like.

Ordinary actions get there:
- replacing a synced folder with a symbolic link to where it moved;
- renaming a synced file to a name another platform forbids, such as `notes:v2.txt`;
- a command run with `sudo` leaving a synced item that the scan cannot inspect.

The large-deletion prompt catches this only when many entries go at once. A single file, or a small folder, is deleted everywhere without a question, while it still exists on this computer.

Two related cases behave differently today, and neither is right:
- A synced file found by the scan but whose contents cannot be read (seen on 2026-10-20, with two root-owned `0400` files) is kept on the server, because it is treated like a busy file. A change from another computer is still written over it, though, replacing a file this computer could not even read.
- A subfolder that cannot be listed stops the whole sync with `cannot read <folder>`, so one unreadable folder stops everything else from syncing.

## What Changes

- **A skipped item that was synced is held as it was synced.** Neither side changes it:
  - it is not deleted on the server;
  - the server's changes to it wait, and are not written over it on this computer;
  - its synced record is left as it was, so a later run merges normally once it can be synced again.

  This applies to every skip reason: symbolic links, sockets, devices and FIFOs, a name that fails the naming rules, an item that cannot be inspected, and a file whose contents cannot be read.
- **A skipped folder holds everything synced below it,** since nothing below it is read.
- **A synced item renamed to a forbidden name is held too.** It is recognized as a rename is (the same inode, unchanged), rather than looking like a deletion of the old name.
- **A subfolder that cannot be listed is skipped, not fatal.** It is reported, and everything synced below it is held, while the rest of the folder syncs. The sync folder itself that cannot be read is still refused, as now.
- **The report says when a held item's synced version stays on the server,** so the user knows why it neither syncs nor disappears.
- Busy files, which change while they are read, keep their current behaviour.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `sync-folder`: *What is skipped* adds items that cannot be read, and subfolders that cannot be listed, to what is skipped and reported.
- `sync-safety`: a new requirement, *Skipped items are never deleted*: a skipped item that was synced, and everything synced below a skipped folder, is held as synced on both sides.

## Impact

- `crates/klenba-client/src/sync/scan.rs`:
  - a subfolder that cannot be listed becomes a skipped item;
  - skipped items carry their fingerprint where the scan has one.
- `crates/klenba-client/src/sync/plan.rs`: a held set, standing at its synced state locally and remotely, and recording nothing, built from the existing busy and unreadable mechanisms.
- `crates/klenba-client/src/sync/run.rs`: passes the skipped items to the planner. Today only their report lines reach the planner.
- `crates/klenba-client/src/sync/skipped.rs`: the report line for a held item.
- Tests in `plan.rs`, `scan.rs` and `crates/klenba-client/tests/sync_run.rs`.
- `docs/client.md`, where it describes what is skipped.
- No server, protocol or format change. The daemon gets the same behaviour, through the same run.
