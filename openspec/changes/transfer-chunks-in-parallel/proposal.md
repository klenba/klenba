# Proposal

## Why

The client uploads and downloads one chunk at a time, one file at a time. That was fine against a server on the same network writing to its own disk. With chunks in Cloudflare R2, every chunk makes a round trip from the client to the server and on to R2, and those round trips add up: downloading 1.1 GB took 152 s from R2, against 30 s from the server's disk (`store-chunks-in-object-storage`, task 5.2). The time goes on waiting, not on the connection.

## What Changes

- **Downloads overlap.** While a sync places files in its usual order, the content of the next files is fetched ahead into temporary files, several files and several chunks of each at once. Each file's chunks are still written in order, decrypted and checked as today.
- **Uploads overlap.** A file's chunks are uploaded several at a time while the file is still being read, and the next files carry on while earlier uploads finish. Everything a batch needs is uploaded before the batch is committed, as today.
- **Bounded:**
  - at most 8 chunks at a time, in both directions, held in memory for at most as long as it takes to write or upload them (so at most 64 MiB, usually far less);
  - at most 8 files fetched ahead of the file being placed.
- **Nothing else changes:** the order files are placed in, the crash safety of each step, the errors a sync reports, and the protocol. A sync interrupted mid-transfer leaves only temporary files, which the next sync already clears.
- Not in this change: a setting for the limit, resuming half-downloaded files, server changes.

## Capabilities

### New Capabilities

None.

### Modified Capabilities
- `client-sync`: transfers run several at a time, within fixed bounds, with the crash safety and results of a sync unchanged.

## Impact

- `crates/klenba-client/src/sync/apply.rs`: fetching content ahead of the disk steps, and pipelined chunk uploads.
- Tests of order, bounds, errors and interruption; the existing sync tests unchanged.
- No new dependencies (tokio's tasks and semaphore); no server or protocol changes.
- A real-server check: the same 1.1 GB download to a second computer, and a large upload, timed against today.
