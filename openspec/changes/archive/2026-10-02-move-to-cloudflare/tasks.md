# Tasks

## 1. Shared pieces

- [x] 1.1 Add the export format to `klenba-protocol` (design D1), and move `parse_size` and `format_size` to `klenba-core`. Verify:
  - a JSON round-trip test of the format, against a committed sample;
  - the sizes' existing tests pass in their new home;
  - `klenba-server admin quota` and `users` behave as before.

## 2. The home server

- [x] 2.1 Add `klenba-server admin export <file>` (D2): one read snapshot, the server secret, mode 600. Verify a test that exports a `TestServer` holding a user, a second device, commits and chunk records, and reads back every row, the sequence value, the usage and the secret.

## 3. The Worker

- [x] 3.1 Add the import routes (D3): accounts, a namespace, and the report, each imported only into an empty object, skipped when identical and refused otherwise. Add the location hint `oc` on every stub (D5). Verify D8's export-then-import test passes under Miniflare.
- [x] 3.2 Prepare deploying (D5, D6):
  - pin wrangler in `package.json`;
  - add `wrangler.toml`'s production settings and its `cloudtest` environment;
  - let the harness run against `KLENBA_WORKER_URL`;
  - let `Backend::stored_files` return none.

  Verify:
  - every Worker test still passes under Miniflare;
  - `npx wrangler deploy --dry-run` succeeds for both environments.

## 4. The client

- [x] 4.1 Add the admin calls to the API client and `klenba admin` (D4), with the token in the keychain under the server's URL, and `--server`. Verify:
  - tests against the Worker under Miniflare for invite, users, disable, enable and quota;
  - a refused token is forgotten;
  - `klenba admin --help` lists every command.

## 5. Documentation

- [x] 5.1 Add "Running on Cloudflare" and "Moving from a home server" to `docs/server.md`: deploying, the admin token, `klenba admin`, and D7's switch and rollback as numbered steps. Verify each command in it against the code.

## 6. CI

- [x] 6.1 Push, and verify all four CI jobs pass on the last pushed commit.

## 7. With the owner

- [x] 7.1 The test deployment (D6): create the `klenba-test` bucket, deploy `cloudtest`, and run the shared suite, the Worker's tests and the failing case against it. Record the results here, then delete the deployment and the bucket.

  Results, 2026-10-02, at `klenba-cloudtest.wellstocked.workers.dev` from Adelaide (edge `ADL`):
  - The first run failed one case, `an_interrupted_upload_stores_nothing`. It wrote its half upload to a raw TCP socket, which cannot reach an HTTPS address. It now stops the upload through reqwest, with a body that fails halfway, and passes on the home server, under Miniflare and on Cloudflare.
  - Then all passed: admin 2, api 29 (the shared suite), import 2, workerd 17.
  - The failing case passed, run last and on its own, and the Worker answered normally afterwards.
  - Placement: a call to an object adds about 10 to 25 ms to a request that reaches none. Objects in North America would add about 150 ms or more, so they are in Oceania.
  - Then `klenba-cloudtest`, its token and the `klenba-test` bucket were deleted, the same day.
- [x] 7.2 Deploy the production Worker (D5): log in, name the home server's bucket, set the admin token as a secret, deploy. Verify `/v1/health` answers at its `workers.dev` address.

  Done 2026-10-02:
  - Logged in to the Cloudflare account that holds the home server's bucket. `bucket_name` is `klenba-local`, the home server's.
  - Deployed `klenba` at `https://klenba.wellstocked.workers.dev`. For about 15 seconds it answered Cloudflare's `error code: 1042` while the new address spread. Then `/v1/health` answered `{"status":"ok"}`. The test routes are not there.
  - The owner set `KLENBA_ADMIN_TOKEN`, kept in their password manager. The admin routes answer 401 with no token, and with a wrong one.
- [x] 7.3 The switch (D7):
  1. before it: attach `api.klenba.app`, with `workers.dev` off, and check `/v1/health` there; build `klenba-server:export` from the home server's checkout; update the owner's client;
  2. stop the home server;
  3. export;
  4. `klenba admin import` into `https://api.klenba.app`, with the report agreeing;
  5. on the owner's computer: `klenba logout --force`, `klenba login https://api.klenba.app yuritomanek`, a sync, `klenba start`, and the imported copy of this device revoked;
  6. check `klenba status`, then one small edit synced and seen in `klenba history`.

  Record each result here.

  Results, 2026-10-02:
  1. The owner deployed with `api.klenba.app` as a custom domain (`klenba.app` is in the same Cloudflare account). `/v1/health` answered `{"status":"ok"}` there at once, and the admin routes 401 without the token. The `workers.dev` address answers 404.
     Built `klenba-server:export` from the home server's checkout at `0699ecc`; its `admin --help` lists `export`. The container still runs `klenba-server:latest`. Installed the new client on the owner's computer; `klenba admin` is there, and `klenba status` still answers from the home server.
  2. Stopped the home server, at 07:56 ACST. Docker had to kill it after 10 seconds (exit 137): the server stops only on Ctrl-C, not on SIGTERM. A follow-up, not part of the move.
  3. Exported in a one-off `klenba-server:export` container on the volume, with its settings and secret files: 1 user, 1 device and 1 namespace (162 entries, 176 revisions, 588 chunks). Copied to the owner's computer, readable only by them, and removed from the volume.
  4. The owner ran `klenba admin import` into `https://api.klenba.app`. Accounts and the one namespace were imported, and the report agreed: 1 user, 1 invite and 1 device; sequence value 176, 1.2 GiB, 162 entries, 176 revisions and 588 chunks. The file was then deleted.
  5. The owner ran `klenba logout --force` and `klenba login https://api.klenba.app yuritomanek`. The new sign-in is `df37f655…`, and `klenba status` showed 1.2 GiB. The first `klenba sync` took under 2 seconds: "Everything is up to date", so nothing was uploaded. `klenba start` turned background sync back on. The imported sign-in, `5b34ef76…`, was revoked.
  6. A new one-line file, `moved-to-cloudflare.txt`, synced within seconds, and `klenba history` shows it as v1, after the home server's history.
  7. Old bytes through the Worker: the owner ran `klenba restore ~/Klenba --at "2026-10-01 08:04"`, which brought back `split-check-2026-10-01.bin` (3,000,000 bytes), written to `klenba-local` by the home server on 1 October. It downloaded and decrypted through the Worker, and synced back up.
- [ ] 7.4 When the owner is satisfied, retire the home server (D7): remove the container, keep the volume and its backups, remove the proxy host. Record the date here.
