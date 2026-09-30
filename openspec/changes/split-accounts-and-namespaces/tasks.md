# Tasks

## 1. Storage traits split by owner

- [x] 1.1 Replace `Store`/`StoreTx` with `AccountStore`/`AccountTx` and `NamespaceStore`/`NamespaceTx` as in design D1:
  - The namespace transaction is bound to its namespace when it begins, and its methods drop the argument.
  - New methods: `usage`, `owned_namespaces`, and `user_summaries` without usage.
  - `seq` and `usage` read 0 for a namespace with no row (D4).
  - `SqliteStore` implements both pairs, still with one pool and one writer.
  - Rewrite the `store/` module docs to state the two contracts from D3, without the lock outliving the commit.

  Verify it compiles with no schema or migration change (`git diff --stat` shows nothing under `migrations/`).
- [x] 1.2 Move `has_chunks`, `chunks_after`, `set_every_chunk_name`, `server_meta` and `set_server_meta` onto the SQLite transaction itself (D2), and switch `datadir` and `move_chunks` to them. Verify the `datadir` and `move_chunks` tests pass unchanged.
- [x] 1.3 Adapt the existing rules to the new traits without changing their shape yet:
  - Namespace work runs in namespace transactions.
  - Mounts, owner and quota are read through accounts transactions.
  - `admin::*` becomes generic over the new traits.

  Verify the whole server and client test suites pass unchanged.
- [x] 1.4 Split the store-level tests into an accounts conformance suite and the namespace store cases (D10):
  - invites, users, devices, mounts and ownership;
  - serialized writes on each side;
  - an empty namespace reads 0.

  Each backend supplies a hook that makes a fresh namespace. Verify both suites run against SQLite and pass.

## 2. The namespace service

- [x] 2.1 Add the `Namespace` handle with the calls in D5 (store, ID, notifier and blob store). Move the sync rules (commit with its limits, changes, revisions) and the chunk calls (missing, `chunk_name`, `record_chunk` with its three outcomes, cleanup) under it:
  - Each call is at most one transaction and makes no accounts calls.
  - `commit` wakes waiters after it commits.

  Verify the namespace conformance suite (the current sync and cleanup cases, rewritten against the service) passes, plus new cases for `record_chunk` (recorded, already stored, over quota with and without usage elsewhere).
- [x] 2.2 Add `wait(cursor, timeout)` and `seq()` to the namespace: subscribe first, then read the sequence value (D9). Verify tests that a commit wakes a waiter, that a commit made between subscribing and reading is not missed, and that the timeout returns false.
- [x] 2.3 Make blob listing per namespace. `BlobStore::list` becomes `list(namespace)`: the namespace's directory on disk, the `chunks/<ns>/` prefix in the bucket. Add `sweep(now)` to the namespace. Verify:
  - the blob conformance suite passes for disk and the test bucket, with a case where two namespaces' bytes are listed apart;
  - a sweep test removes leftover bytes in its own namespace only and keeps recorded ones.

## 3. The accounts service

- [x] 3.1 Move the functions in `accounts.rs` onto `AccountStore` with their behaviour unchanged (D6):
  - `authenticate` also returns the user's mounts from the same transaction.
  - Add `namespace_quota(ns)` (the owner's quota and other namespaces, or none), `owned_namespaces(user)` and `namespaces()`.
  - `account` no longer adds up usage.

  Verify unit tests for the new calls, and that signup still creates the user, namespace row, mount and device in one transaction (a failed signup leaves none of them).

## 4. The HTTP layer

- [x] 4.1 Add the mounts to `AuthDevice`, and check them in every namespace route before calling the namespace (D7): changes, revisions, commit, missing, upload and download, returning 403 as today. Remove `require_mounted` from inside the rules. Verify an HTTP test that each of these routes returns 403 for an unmounted namespace and reveals nothing.
- [x] 4.2 Compose upload and download (D8). Upload: check whether the chunk is already stored, put the bytes, get the owner's quota from accounts, then `record_chunk`, discarding the bytes when the chunk was already stored or over quota. Download: `chunk_name`, then the bytes. Verify the existing chunk, quota and transfer tests pass unchanged, plus an HTTP test that the quota counts against the namespace owner.
- [x] 4.3 Compose `/v1/wait` (D9). Check every namespace is mounted, return at once those already past their cursor, otherwise wait on each and add any others that are past when the first wakes. Verify the existing wait tests pass, plus one waiting on two namespaces that is woken by a commit to either.
- [x] 4.4 Compute usage for `GET /v1/account` and `admin users` from `owned_namespaces` (D9). Verify the existing account and admin usage tests pass unchanged.

## 5. Housekeeping per namespace

- [x] 5.1 Change the hourly loop in `lib.rs` to ask accounts for every namespace and call `cleanup` on each. Every 24th pass it also calls `sweep` on each, and `remove_interrupted` once (D9). Verify a test with two namespaces: an uncommitted chunk older than a day is removed from each, and leftovers are swept from each, while committed chunks are kept.

## 6. End to end

- [x] 6.1 Verify the whole workspace passes on all three CI jobs (check, image, macOS). Confirm no file under `migrations/` changed and no protocol type changed.
- [x] 6.2 On the owner's server: deploy the new image over the existing data and check:
  - `klenba status` on Omarchy is idle;
  - a new file syncs to a second computer, and a deleted one comes back with restore;
  - `admin users` shows the same usage as before the upgrade.

  Record the results here.
  - 2026-10-01: the server on 192.168.1.116 rebuilt from `8d4a993` and started over its existing data volume, with the old image kept as `klenba-server:before-split`. It started and listened as before.
  - `admin users` before and after: `yuritomanek  active  1.2 GiB of unlimited, 1 device`, identical.
  - On Omarchy, `klenba status` was idle and showed 1.2 GiB, now summed over the namespaces the account owns.
  - A new 2.9 MiB file uploaded from Omarchy. A temporary second computer (`KLENBA_HOME=~/klenba-check`) then synced the whole folder: 149 files in 25.4 s (23.8 s before this change), all identical to Omarchy's by SHA-256.
  - The file was deleted on Omarchy and was then deleted on the second computer. `klenba restore` brought it back on Omarchy, and it arrived on the second computer identical by SHA-256.
  - Afterwards, the temporary computer was signed out and its folder removed, and the test file was deleted.
