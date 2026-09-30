# Tasks

## 1. Slots and download order

- [x] 1.1 Move the sync's namespace keys into an `Arc` owned by the `Syncer` and shared with the applier; verify the existing sync tests pass unchanged
- [x] 1.2 Add the shared limit (8 slots for one sync run) and fetching one file's chunks as in design D2: slots taken in chunk order, requests as spawned tasks that fetch envelopes only, chunks decrypted, checked and written front to back, each slot freed once its chunk is written. Put the fetching of envelopes behind something tests can fake; verify unit tests with a fake that answers out of order and slowly for early chunks: chunks written in order, never more than 8 slots held, no deadlock, and the same with several files sharing the slots

## 2. Fetching ahead

- [x] 2.1 Add the prefetcher (design D3 and D4): the files of the `Create`-with-content and `Download` steps, fetched up to 8 ahead of the step loop, each into its own temporary file; the steps take finished fetches instead of fetching; an error kept until the step loop reaches that file; dropping the prefetcher aborts unfinished fetches and removes their temporary files; verify integration tests for each client-sync "Transfers run several at a time" scenario, and that the existing sync, crash-safety and binary tests pass unchanged

## 3. Uploads

- [x] 3.1 Pipeline uploads (design D5): each missing chunk takes a slot, is encrypted, and uploads in a spawned task while reading carries on into the next file; each batch waits for all its uploads before committing, and the first failure aborts the rest; verify integration tests uploading many small files and one large file, and an upload failing mid-batch failing the run as today

## 4. End to end

- [x] 4.1 Verify the whole workspace passes on both CI jobs
- [x] 4.2 On the owner's server and Omarchy: download the 1.1 GB video folder to a second computer and upload a large file, timing both against the 152 s measured before, and compare checksums; verify each is observed working, with results recorded here
  - 2026-09-30: the server on 192.168.1.116 with chunks in Cloudflare R2, and Omarchy running the new client (background sync restarted on it).
  - The 1.1 GB video folder (148 files) downloaded to a second computer in 23.8 s, against 152 s one chunk at a time: about 6.4 times faster, and faster than the 30 s it took from the server's disk before R2. All 147 videos were identical to the originals by SHA-256, and no temporary files were left.
  - A 200 MB file uploaded in 18.1 s (about 11 MB/s, most likely the home upstream). There is no earlier upload through R2 to compare with. Omarchy's background sync received it 7 s later, identical by SHA-256.
