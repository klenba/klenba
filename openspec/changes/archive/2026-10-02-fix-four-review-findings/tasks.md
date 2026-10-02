# Tasks

## 1. Bodies on the Worker

- [x] 1.1 Read non-upload bodies only up to `MAX_JSON_BODY` on the Worker, refusing by declared length or once passed, and draining the rest (design D1). Verify, under Miniflare:
  - a body declaring 64 MiB is answered 413, and the requests beside it are answered;
  - a chunked body over 16 MiB, with no declared length, is answered 413;
  - a small chunked JSON body is accepted;
  - every existing Worker test passes, the `MAX_JSON_BODY + 1` case among them.

## 2. The rules

- [x] 2.1 Validate the username in `login`, `recover` and `recovery_bundle`, and count an invalid one against the address only (D2). Verify:
  - a shared API suite case, passing on the home server and under Miniflare: a 1 MiB username is answered as an unknown one in all three calls, and ten such attempts throttle the address;
  - a `klenba-rules` accounts conformance case: no failure is stored under the long name.
- [x] 2.2 Refuse creating the root (D3). Verify a `klenba-rules` namespace conformance case passing on SQLite and under Miniflare: a `create` with the root's ID fails with `exists`, and the changes feed has no such entry.

## 3. Logout

- [x] 3.1 Make stash recovery callable without a sync run, put parked items back at the start of `logout`, and refuse when any cannot go back. Make `forget` refuse to delete a stash slot that holds anything (D4). Verify, in `klenba-client`'s tests:
  - after a sync stopped right after a stash, `logout` puts the file back and removes `.klenba`;
  - the same with `--force` and the server stopped;
  - with the file's place taken, `logout` fails naming the stash, and the configuration, keys and stash remain.

## 4. Record and CI

- [x] 4.1 Commit `docs/review-2026-10-02.md`, with a note at its top saying which findings this change fixed. Push, and verify all four CI jobs pass on the last pushed commit.

## 5. With the owner

- [x] 5.1 Redeploy the Worker and install the new client. Then check, against `api.klenba.app`, that a request declaring a 64 MiB body is answered 413, and that `klenba status` still answers. Record the results here.

  Done 2026-10-02:
  - The owner redeployed: `api.klenba.app (custom domain)` and `schedule: 0 * * * *`. `/v1/health` answered 200, and the test-only route 404, as the live build does.
  - A 64 MiB body to `/v1/login` was answered 413 `too_large`, after all 67,108,864 bytes had gone up (7 seconds). `/v1/health` answered 200 straight after.
  - The new client is installed at `~/.local/bin/klenba`, and `klenba start` put background sync on it at 16:41. It synced straight away, and `klenba status` showed 1.2 GiB.
