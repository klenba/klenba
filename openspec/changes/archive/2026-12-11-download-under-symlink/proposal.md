# Proposal

## Why

A download placed below a local symbolic link is written through the link, outside the sync folder, and recorded as synced. The next run reads it as deleted here and deletes it on the server, and then on every other computer (issue #7). One link in a folder is enough to lose files everywhere, and below 5 files the deletion confirmation never asks.

## What Changes

- A new file or folder from the server is placed only when every folder above it, up to the sync folder, is a real folder on disk. Otherwise it is skipped and reported, and nothing is recorded as synced, so a later run tries again.
- The same holds for an item put back from the stash (a move or a rename): today only the folder directly above it is checked, so a link higher up is followed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `sync-safety`: a new requirement, that nothing the sync places lands below a symbolic link, and that what it could not place is never read as deleted.

## Impact

- `crates/klenba-client/src/sync/apply.rs`: the `Create` and `Unstash` disk steps.
- `crates/klenba-client/tests/sync_run.rs`: the issue's sequence as a test.
- No change to the protocol, the server, the formats or the local state.
