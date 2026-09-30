# Proposal

## Why

The server keeps chunk bytes, nearly all of an account's volume, in its own data directory. The project owner wants storage that grows without managing disks, and eventually to run the server on Cloudflare, where nothing important may live on the server's own disk. Keeping chunks in Cloudflare R2 through the S3 API is the first step; the metadata database stays on the server's disk until a later change moves it, most likely to Durable Objects.

## What Changes

- **A choice of chunk store.** The server can keep chunk bytes in an S3-compatible bucket (Cloudflare R2, Amazon S3, MinIO) instead of its data directory, chosen by configuration. Disk stays the default.
- **New settings:** `chunk_store` (`disk` or `s3`), `s3_endpoint`, `s3_bucket`, `s3_region` and `s3_access_key_id`, each overridable by its `KLENBA_*` environment variable as today. The secret key comes from `KLENBA_S3_SECRET_ACCESS_KEY` or from a file named by `s3_secret_access_key_file` (for Docker secrets), never from the config file itself.
- **Unique names, recorded.** Every stored chunk gets a unique name, recorded with its row in the database. Uploads store their bytes before taking any lock, and the lock only covers the database. Nothing is ever renamed or copied, which is also all R2's Workers binding offers. Disk storage works the same way; chunks already on disk keep the names they have.
- **Leftovers removed.** Bytes that were stored but never recorded (an upload interrupted between the two) are removed a day later, in either store.
- **Moving existing chunks:** `klenba-server admin move-chunks`, run with the server stopped. It copies every chunk from the data directory to the bucket, checks each, then switches the database to the bucket in one step. It can be run again after an interruption. The local files are kept until the operator removes them.
- **No mixing stores.** The database records which store its chunks are in, and the server refuses to start when the configured store is a different one.
- Not in this change:
  - a local cache of chunks;
  - moving the database, or the server itself, to Cloudflare;
  - removing old versions to save space.

## Capabilities

### New Capabilities

None.

### Modified Capabilities
- `chunk-storage`: chunk bytes in the configured store, disk or an S3-compatible bucket; leftovers of interrupted uploads removed.
- `server-admin`: the chunk store settings, `admin move-chunks`, and refusing to start against a store the chunks are not in.

## Impact

- **`klenba-server`:**
  - its settings;
  - the blob store interface, with the disk store moved to unique names and a new S3 store;
  - chunk upload, download and cleanup;
  - a migration recording each chunk's name and the store in use;
  - opening the data directory, and the new admin command.
- **Dependencies:** an S3 request signer, using the `reqwest` already in the workspace for HTTP; and, for tests only, an S3-compatible server run inside the test process.
- **Docs:** `docs/server.md`, covering choosing a store, the R2 settings, and moving existing chunks.
- **Deployment:** on the owner's server, create an R2 bucket and an API token, stop the server and back it up, run `move-chunks`, and restart with the new settings.
