# Tasks

## 1. Settings and dependencies

- [x] 1.1 Add the `chunk_store` and S3 settings (design D7): defaults, `KLENBA_*` overrides, the secret key only from `KLENBA_S3_SECRET_ACCESS_KEY` or `s3_secret_access_key_file`, a secret in the config file refused, the required settings for `s3`, and HTTPS unless localhost; add them to the settings table in `docs/server.md`; verify config unit tests for each server-admin "Configuration" scenario
- [x] 1.2 Add `rusty-s3`, make `reqwest` (rustls) a normal dependency of the server, and add an S3-compatible server for tests (`s3s`, over an in-memory bucket, behind the `test-support` feature); verify `cargo build --workspace` and `cargo deny check` pass

## 2. The blob contract

- [x] 2.1 Change `BlobStore` to `put` (returning a unique name), `get`, `delete` and `list`, as in design D1, and move `DiskBlobStore` onto it: temp file, fsync, rename to its unique name and fsync the folder, all outside any lock, with chunks from before this change read from their old paths, and the temp files of interrupted writes removed once a day old; add a blob store conformance suite; verify the disk store passes it
- [x] 2.2 Add the S3 store (design D6): PutObject, GetObject, DeleteObject and ListObjectsV2 signed with `rusty-s3` over `reqwest`, keys `chunks/<namespace>/<chunk id>.<suffix>`, transient failures retried three times with backoff; verify the conformance suite passes against the in-process S3 server, and can be pointed at a real bucket through an environment variable

## 3. The server on either store

- [x] 3.1 Add the migration (`chunks.blob_name`, and `server_meta` with `chunk_store` set to `disk`), and change the store methods to take and return chunk names; verify a migration test that a database from before this change serves its chunks from their old paths and records `disk`, and the store conformance suite updated for names
- [x] 3.2 Run upload, download and cleanup as in design D4, add the daily leftover sweep (D5), and choose the store from the settings in `datadir` and the server's state; verify chunk tests over both stores for every chunk-storage "Chunk store" and "Cleanup of uncommitted chunks" scenario, including the sweep never removing a recorded chunk's bytes however young, and that the existing server tests pass
- [x] 3.3 Record the store in use and refuse to start on a different one (D8), and have `serve` hold `server.lock` in the data directory; verify tests for each server-admin "Chunk store in use" scenario, both ways round

## 4. Moving chunks

- [x] 4.1 Add `klenba-server admin move-chunks` (design D9), and a "Keeping chunks in R2" section in `docs/server.md`: the bucket and API token, the settings, the secret file for Docker, backing up, moving, checking, and removing the local chunks; keep the documentation test running every documented command, pointing `move-chunks` at the in-process S3 server; verify integration tests for each server-admin "Moving chunks to a bucket" scenario

## 5. End to end

- [x] 5.1 Let the test server run on the S3 store, and add client tests over it: two computers syncing, a restore, and a large file in many chunks; verify they pass under `cargo test --workspace` on both CI jobs
- [x] 5.2 On the owner's server: back up the data volume, upgrade and restart (still on disk), create an R2 bucket and API token, stop, configure, run `move-chunks`, and start on R2; then on Omarchy sync, download the video folder to a second computer and compare checksums, restore a file, and see the leftover sweep run; verify each step is observed working, with results recorded here
  - 2026-09-30: the server on 192.168.1.116 behind Nginx Proxy Manager, a Cloudflare R2 bucket, and Omarchy with the video folder (147 files, 1.07 GB).
  - Backed up (1.1 GB), upgraded and restarted on disk: the migration ran, the server started normally, and status and history worked.
  - The first `move-chunks` failed with "the bucket setup failed: builder error". The server image had no certificate authorities, so the S3 client could not set up HTTPS. Fixed by installing `ca-certificates` in the image, with bucket errors now giving their causes (`659e4e7`). The failure was reproduced with the image locally, and the fix checked there.
  - The second `move-chunks` moved every chunk, and the server started on R2.
  - Omarchy's background sync reconnected, and a new 3 MB file uploaded to R2 within a second.
  - A second computer downloaded everything from R2 (148 files, 1.1 GB) in 152 s. All 147 videos were identical to the originals by SHA-256, and the new file too.
  - The download was about five times slower than from the server's disk (30 s), because each chunk goes from R2 to the server to the client, one at a time. Downloading several chunks at once is a follow-up.
  - A deleted video was restored from R2, identical to the original.
  - The leftover sweep ran at startup: it listed the bucket with the API token and found nothing to remove, with no error.
