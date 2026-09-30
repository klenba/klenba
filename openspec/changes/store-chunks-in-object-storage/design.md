# Design

## Context

- **The database decides which chunks exist; the blob store only holds bytes.** `chunks` rows record each chunk's size, upload time and whether a committed revision references it. `BlobStore` has four operations: `write_temp` (durable but invisible), `install` (make it visible as the chunk, atomically), `get` and `delete`.
- **Upload** writes the temp blob outside any lock, then, holding the namespace write lock, checks the row and the quota, installs, and inserts the row. **Cleanup** (hourly) deletes the rows of unreferenced chunks older than a day, then their bytes, still holding the lock, so no upload can reinstall the same name meanwhile. With SQLite, the write lock is effectively the whole server's.
- **On disk,** `install` is a rename into `chunks/<namespace>/<first two hex digits>/<chunk id>`: instant and atomic. Object stores have no rename, and R2's Workers binding has no copy either.
- **The upload, download and cleanup code is already generic over `BlobStore`,** but the server's state and `datadir::open` hard-code `DiskBlobStore`.
- **Settings** come from a TOML file with `KLENBA_*` environment overrides (`listen`, `data_dir`, `trusted_proxies`), validated at startup with errors naming the setting.
- `reqwest` 0.13 is in the workspace (the client, and the server's tests).

## Goals / Non-Goals

**Goals:**
- Chunk bytes in an S3-compatible bucket, with the lock never held while talking to the bucket.
- One blob contract for disk and bucket, so upload, download and cleanup stay one piece of code, tested once against both.
- A contract R2's Workers binding can meet (put, get, delete, list), so the later move to Cloudflare keeps it.
- Moving an existing server's chunks without losing any, and without a server ever reading from the wrong place.

**Non-Goals:**
- Moving chunks back from a bucket to disk.
- Checking the bucket in `GET /v1/health`.
- Presigned URLs, so clients upload straight to the bucket.

## Decisions

### D1. Unique names, recorded in the database

Every stored chunk gets a name no other write uses: the chunk ID plus a random suffix. `put` stores the bytes under a new name and returns it; the name is recorded in the chunk's row. The contract becomes:

```text
put(namespace, chunk, bytes) -> name     durable when it returns; called outside any lock
get(namespace, chunk, name) -> bytes?
delete(namespace, chunk, name)           a missing blob is not an error
list() -> (namespace, chunk, name, stored at)...   for sweeping leftovers
```

- **Why:** with a unique name, a blob nobody recorded is simply garbage. So `put` can happen before the lock, and nothing is renamed or copied afterwards. Two uploads of one chunk write two names; the one recorded first wins, and the other is deleted.
- **Cleanup no longer needs the lock while deleting bytes.** A later upload of the same chunk writes a new name, so deleting the old one can never remove bytes a row still points at.
- **Alternative: temp object plus a server-side copy under the lock.** Rejected: it keeps a bucket request inside the server-wide lock for every chunk, and the Workers binding has no copy.
- **Alternative: `install` as a plain PUT under the lock.** Rejected: every commit on the server would wait on uploads crossing the home upstream.

### D2. Names and layout

- **Disk:** `chunks/<namespace>/<first two hex digits>/<chunk id>.<suffix>`. `put` writes a temp file, fsyncs it, renames it to its unique name and fsyncs the folder, all outside the lock.
- **Bucket:** `chunks/<namespace>/<chunk id>.<suffix>`. One PUT, which is atomic: the object is either whole or absent. The `chunks/` prefix leaves room for other things in the bucket later, such as database backups, and the sweep only ever touches keys under it that parse as chunk names.
- **The suffix** is 16 random hex digits. Chunks stored on disk before this change have no suffix; their rows record no name, which means the old path.

### D3. The database

A migration adds:

- `chunks.blob_name TEXT`: the name's suffix, or NULL for a chunk from before this change (disk only).
- `server_meta (key, value)`, holding `chunk_store`: `disk`, or `s3:<endpoint>/<bucket>`. The migration writes `disk`, since every existing chunk is on disk.

Store methods change to match: `insert_chunk` takes the name, the chunk lookup returns size and name, and `unreferenced_chunks` returns names. The conformance suite covers them.

### D4. Upload, download and cleanup

```text
upload:   row exists?                     -> done (write-once)
          name = put(bytes)               outside the lock (the slow part)
          -- lock --
          row exists now?                 -> unlock, delete(name), done
          over quota?                     -> unlock, delete(name), 507
          insert row (size, name), add usage, commit
download: row -> get(its name), 404 if no row
cleanup:  -- lock -- delete stale unreferenced rows, commit -- unlock --
          delete their bytes by name
```

A failed `delete` is only logged: the leftover sweep removes it later.

### D5. Sweeping leftovers

Once a day, the cleanup loop lists the store and deletes every blob that is at least a day old and whose name no row records. That covers an upload interrupted between `put` and the commit, and a delete that failed. On disk it also removes temp files a crash left behind.

Listing a bucket costs one request per 1000 objects: about 500 objects for the owner's 1 GB, so negligible, and cheap even for a large account at once a day.

### D6. The S3 store

- **The client:** a small request signer (the `rusty-s3` crate, which does SigV4 signing and parses list responses) over the workspace's `reqwest` with rustls. It needs four operations: PutObject, GetObject, DeleteObject and ListObjectsV2, with path-style URLs. Objects are at most 8 MiB + 58 bytes, so there are no multipart uploads.
- **R2** uses region `auto` and an endpoint `https://<account id>.r2.cloudflarestorage.com`.
- **Retries:** transient failures (connection errors, 5xx, 429) are retried three times with backoff. A request that still fails becomes the same 500 that a disk error gives; clients already treat that as "try again later".
- **Alternatives:**
  - `object_store`: robust, but brings a second HTTP stack and far more than four calls.
  - `aws-sdk-s3`: very large for four calls.
  - Signing by hand: rejected, since signatures are easy to get subtly wrong.

### D7. Settings

| Setting | Default | Meaning |
|---|---|---|
| `chunk_store` | `disk` | `disk` or `s3` |
| `s3_endpoint` | none | The endpoint URL; HTTPS unless it is localhost |
| `s3_bucket` | none | The bucket |
| `s3_region` | `auto` | The region (`auto` for R2) |
| `s3_access_key_id` | none | The access key ID |
| `s3_secret_access_key_file` | none | A file holding the secret key |

- **The secret key** comes from `KLENBA_S3_SECRET_ACCESS_KEY` or from the file, never from the config file. A config file containing a secret key is refused, naming the setting.
- **With `chunk_store = "s3"`,** every S3 setting except the region is required, and a missing one stops the server at startup, naming it.

### D8. Refusing the wrong store

When the data directory opens, the configured store is compared with `server_meta.chunk_store`. If they differ, the server refuses to start and says where the chunks are. For example: "the chunks are in the data directory; run `klenba-server admin move-chunks` to move them to the bucket, or set `chunk_store = "disk"`".

A server with no chunks yet records whichever store is configured, so a new server can start on a bucket straight away.

### D9. `admin move-chunks`

- **Refuses while the server runs.** `serve` holds `server.lock` in the data directory for its lifetime. `move-chunks` takes the same lock, and refuses if the server has it.
- **Needs the bucket settings configured,** and a database still recording `disk`.
- **Copies each chunk** under a name derived from the move itself (`<chunk id>.moved`), so running it again after an interruption overwrites identical bytes rather than piling up copies. It checks each object's size before counting it copied, and prints progress every 100 chunks.
- **Switches in one transaction** at the end: every row's name becomes `moved`, and `chunk_store` records the bucket. Before that, the database still points at the disk, so an interrupted move leaves a server that starts as before.
- **Keeps the local files.** It prints how many chunks moved, and that `chunks/` in the data directory can be deleted once the server has been checked on the bucket.

### D10. Testing

- **A blob store conformance suite,** run against both stores: unique names, get after put, a missing blob, deleting a missing blob, and listing with upload times.
- **The S3 store against an S3-compatible server started inside the test process,** so both CI jobs run it with no services. It is the `s3s` crate, which speaks the S3 protocol and checks request signatures, over a small in-memory bucket. (`s3s-fs`, its folder-backed server, was dropped: it needs a copyleft crate to build, and the project allows permissive licenses only.) The same tests can point at a real bucket through an environment variable, for the manual check.
- **Chunk flows over both stores:**
  - two uploads of one chunk racing;
  - an upload over quota deleting its bytes;
  - cleanup deleting the bytes;
  - the sweep deleting a leftover but never a recorded chunk, even a young one.
- **Migration:** a database from before this change keeps serving its chunks from their old paths, and records `disk`.
- **`move-chunks`:**
  - a data directory with chunks, moved and then served from the S3 store;
  - an interrupted move run again;
  - refused while `server.lock` is held;
  - the server refusing the wrong store both ways.
- **A manual check with the owner's server and a real R2 bucket:** move the existing chunks, sync and restore from them, and see the leftover sweep run.

## Risks / Trade-offs

- [Uploads from the home server cross its internet upstream to R2] → Large uploads are slower than today. Accepted until the server itself moves; downloads come over the faster downstream.
- [The bucket is unreachable] → Uploads and downloads fail with 500 and clients retry, as with a disk error. Commits, listings and history don't touch the bucket and keep working.
- [The secret key leaks through `docker inspect`] → The secret-file setting exists for exactly this; the docs recommend it for Docker.
- [A bucket shared with other data] → Everything lives under `chunks/`, and the sweep only deletes keys that parse as chunk names.
- [An operator deletes the local chunks before checking the bucket] → `move-chunks` keeps them and says to delete them only after checking; the backup step comes first in the docs.
- [The database is still on one disk at home] → Unchanged by this change, and the reason the next change moves it. Backups remain essential.

## Migration Plan

1. Back up the data volume.
2. Upgrade the server. The migration adds the columns and records `disk`, and the server keeps serving from disk.
3. Create an R2 bucket and an API token with read and write access to it.
4. Stop the server, add the S3 settings, and run `klenba-server admin move-chunks`.
5. Start the server, and check that files download and a restore works.
6. Delete the data directory's `chunks/`.

To roll back before step 6, set `chunk_store = "disk"` and restore the backup. The move changes nothing in the database until it has copied every chunk.

## Open Questions

- The sweep's timing (once a day, for blobs older than a day). It can change without changing the specs.
