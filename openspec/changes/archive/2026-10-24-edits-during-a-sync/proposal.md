# Proposal

Status: ready-for-agent

## Why

A file edited while a sync is under way can be recorded as synced with the content it had before the edit. The edit then never reaches the server, and no message says so.

The cause is the record a sync keeps of each file it has synced: its size, modification time and inode. A sync takes that record from the disk *when it writes the row*, which can be well after it read the file. A later run finds a file matching its record and does not read it again. So an edit made in between looks like no change at all.

CI's run 825 hit this in `a_manual_sync_takes_its_turn_with_the_daemon`:
- the daemon found `mine2.txt` just after the test created it, while it was still empty;
- the test then wrote its text;
- the daemon committed the empty file and recorded the written one as synced;
- the laptop kept an empty `mine2.txt`.

The same can happen to any person whose app saves a file while a sync is running.

## What Changes

- **A sync records each file as it found it.** A file read from the folder is recorded as the scan saw it. A file a sync downloads is recorded as it was written, just before it was moved into place. In neither case does the record come from the disk after the fact.
- **An edit made during a sync is synced by the next one.** Because the record matches what was sent, not what is there now, the next run sees the edit as a change, reads the file and uploads it. This holds:
  - after the scan, for a file with nothing to do in this run;
  - for a file whose content the server already has, which the upload never reads again;
  - after the upload, before the run records it;
  - just after a download puts a file in place.
- **No change to the existing check.** A file that changes between being read and its chunks being uploaded is still reported as changed and is not committed.
- **Version 0.1.6.** The workspace version goes to 0.1.6, so that the release carries this fix with restart-after-update.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `client-sync`: a new requirement, *Edits during a sync are not lost*: what a run records for a file is what it read or wrote, so that an edit made at any point in the run is synced by the next.

## Impact

- `crates/klenba-client/src/sync/apply.rs`: recording a row no longer looks at the disk for a file's record. It uses the scan's record, or the downloaded file's taken before its rename.
- `crates/klenba-client/src/sync/plan.rs`: the run's progress carries each entry's record (`Progress`), and `agreed()` documents where it comes from.
- `Applier` gains a test-only hook that runs after each action, so that tests can edit a file at an exact point in a run.
- Tests: `sync_run.rs` cases for each point in the run above.
- `Cargo.toml` and `Cargo.lock`: version 0.1.6.
- No format, protocol, state database or server change. Rows written by 0.1.5 stay valid.
