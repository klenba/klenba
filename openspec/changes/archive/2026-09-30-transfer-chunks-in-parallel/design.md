# Design

## Context

- **The apply step** (`sync/apply.rs`) runs three phases in order: disk steps, then server commits (each batch preceded by the uploads it needs), then downloads. Every step records its progress for crash safety before or after it acts; that ordering is what makes an interrupted sync complete correctly next time.
- **Downloads happen in two disk steps,** both through `fetch`: `Create` with content (a new file) and `Download` (replacing a file's content). `fetch` downloads a file's chunks one by one into `.klenba/tmp/dl-<random>`, decrypting and checking each, then sets the mode and time and fsyncs. The step then records an inode hint and renames the file into place. `recover` removes `dl-*` files left by an interrupted run.
- **Uploads:** `upload_content` asks the server which chunks it lacks for a batch, then `upload_file` reads each file again, cuts it into chunks, checks they are the planned ones, and uploads the missing ones, one at a time.
- `Client` is cheap to clone (it wraps a `reqwest::Client`). `NamespaceKeys` holds secrets and is deliberately not `Clone`; the `Syncer` owns it and the `Applier` borrows it.
- The client depends on tokio (full) and has no futures library.

## Goals / Non-Goals

**Goals:**
- Many requests in flight, so time is spent on bandwidth, not round trips, in both directions.
- Fixed bounds on memory, requests and temporary files.
- Nothing about the order of steps, their records, or a sync's results changes. The existing sync, crash and binary tests pass unchanged.

**Non-Goals:**
- A setting for the limit. It stays a constant until real use shows a need.
- Resuming a half-downloaded file after an interruption. Its temporary file is removed and fetched again, as today.
- Parallel reading and chunking of files. Reading stays sequential; only network transfers overlap.

## Decisions

### D1. One limit on chunks in flight: 8 slots

A semaphore with 8 permits is shared by everything one sync run transfers.

- **A download** takes a slot before its request and keeps it until the chunk has been decrypted and written to its file.
- **An upload** takes a slot before encrypting its chunk and keeps it until the upload has finished.

So at most 8 chunks are in memory or on the wire at once: at most 64 MiB (8 × 8 MiB), and typically 16 MiB (8 × 2 MiB).

- **Alternative: separate limits for uploads and downloads.** Rejected: a sync's upload and download phases never overlap (D5), so one shared limit is simpler and equal in effect.

### D2. Downloading one file: slots in chunk order

A file's fetch walks its chunks in order. For each chunk it takes a slot, then starts that chunk's request as a spawned task, which only fetches the envelope, so it needs no keys. Meanwhile the fetch writes finished chunks from the front of its queue in order, each decrypted and checked with the borrowed keys, and releases each slot as the chunk is written.

```text
chunks:   c1   c2   c3   c4   c5 ...
slots:    [take c1][take c2][take c3]...     taken in order
written:  c1 when done -> free, c2 -> free ...   always the oldest first
```

- **Taking slots in chunk order is what prevents deadlock.** A file's oldest unwritten chunk always holds a slot, so it always finishes and makes room. The trap to avoid is a file's later chunks holding all the slots while its first chunk waits for one.
- **The file is written front to back,** so it is complete once its last chunk is written. The mode, time and fsync then follow as today.
- **Alternative: download all of a file's chunks in any order into memory, then write.** Rejected: an unbounded buffer for large files.

### D3. Fetching ahead of the download steps

Before the download phase starts, the list of files it will fetch is known from the plan: the `Create` and `Download` steps with content, in order. A prefetcher starts fetching the first 8 as spawned tasks, each fetch as in D2. Each fetch writes to its own `.klenba/tmp/dl-<random>` file, named when it starts.

- **When the step loop reaches a download,** it takes that file's finished fetch from the prefetcher instead of calling `fetch`, and the prefetcher starts the next file in the list. Everything after that (the inode hint, the checks, the rename) is unchanged.
- **Keys:** spawned fetch tasks decrypt, so the keys move into an `Arc` owned by the `Syncer`. That keeps a single copy of the secrets rather than cloning them.
- **The disk-steps phase** also contains `Create` steps with content (new files). They are prefetched the same way, from that phase's own list.
- **Alternative: run fetches as futures polled alongside the step loop, borrowing the keys** (this needs `futures-util`). Rejected: fetches would only progress while the step loop is waiting, and spawned tasks progress on their own.

### D4. Errors and interruption

- **A fetch that fails** (the network, or a chunk failing its check) keeps its error until the step loop reaches that file. The run then fails with that error, exactly where and how it fails today. Files placed before it stay placed.
- **When a run ends early,** for any reason, the prefetcher is dropped. Dropping it aborts every unfinished fetch and removes its temporary file. `recover` would also remove any the process could not, as today.
- **So an interrupted sync never leaves a partial file in the folder**, since files only enter the folder by rename, and the next sync fetches again whatever was not placed.

### D5. Uploads: a pipeline per batch

`upload_file` still reads and chunks each file in order, and checks each chunk against the plan.

- **Each missing chunk** takes a slot and is encrypted, and then its upload starts as a spawned task owning the envelope and a cloned `Client`. The loop carries on reading, into the next file too.
- **The batch waits for every upload** before it commits, as today, and the first failure aborts the rest and fails the run.
- **A file that turns out to have changed** while being read is still left out of the batch, as today. Uploads already started for its chunks are harmless: unreferenced chunks are cleaned up by the server after a day.

### D6. Testing

- **Unit tests of the D2 order,** with a fake chunk source that answers in a controlled order, slower for early chunks:
  - chunks written in order;
  - never more than the limit held at once;
  - no deadlock when later chunks finish first;
  - the same with several files sharing the slots.
- **Integration tests over a real test server,** as the existing sync tests:
  - many small files and one large file, round trip and byte for byte;
  - a download interrupted mid-fetch leaving nothing partial in the folder, with the next sync completing it;
  - a chunk failing its check giving the same error as today.
- **The existing sync, crash-safety and binary tests** pass unchanged.
- **A timing check on the owner's server:** the same 1.1 GB to a second computer, and a large upload, against the 152 s measured before.

## Risks / Trade-offs

- [More requests at once on a slow home upstream] → Uploads were already limited by bandwidth; 8 in flight fills the link without growing without bound.
- [Temporary files for up to 8 fetched-ahead files] → Their space is taken by the same files moments later, and it is freed on any early end (D4).
- [A fetched-ahead file changes on the server before it is placed] → Nothing new: today's download also uses the plan's content, and the next sync reconciles.
- [The server gets 8 concurrent requests per syncing device] → It already serves concurrent requests; each is independent.

## Migration Plan

Client only. There is nothing to migrate, and nothing changes on disk or on the server.

## Open Questions

- Whether 8 is the best number for real links. It is a constant, easy to change after the timing check, and the specs do not depend on it.
