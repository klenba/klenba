# Tasks

## 1. The sealing, shared

- [x] 1.1 Move the backup key, names and format from `klenba-server` to `klenba_core::backup` (design D2). `seal` and `open` take a version and the bytes after `taken_at`, with version 1 for the home server's contents and version 2 for an export (D1). Verify:
  - the moved tests pass in `klenba-core`: a wrong key, an altered byte, a renamed backup, the wrong time inside;
  - new tests: a version 2 round trip, and each version refused by the other's reader;
  - `klenba-server`'s backup and restore tests pass unchanged;
  - a new test: the home server's listing leaves out a `.klenba-worker-backup` object.

## 2. Taking backups on the Worker

- [x] 2.1 Add an `export` call to each kind of object, answering its rows in one read transaction, and the due rule and retention as plain functions (D3). Verify:
  - native tests: due with none, not due at 23 hours, due after 24, with no key nothing at all; retention keeping the 7 newest of the Worker's kind only;
  - a test under Miniflare: an instance's export calls answer what `GET /v1/admin/import/report` counts.
- [x] 2.2 Add the hourly check (D3):
  - the scheduled handler, and the cron trigger `0 * * * *` in `wrangler.toml`;
  - `POST /v1/admin/backups` and `GET /v1/admin/backups`;
  - test routes for an instance's check and for raw bucket objects;
  - the test key in `tests/miniflare.mjs`.

  Verify, in `tests/backup.rs` under Miniflare:
  - the first check stores one, a check 23 hours later none, and one after 25 hours another;
  - an eighth leaves 7, and a planted home-server backup is still there;
  - a stored backup opens with the test key, holds the instance's export, and its bytes contain no username;
  - `npx wrangler deploy --dry-run` still succeeds.
- [x] 2.3 Add `klenba admin backup` and the client's calls, and document backups on Cloudflare in `docs/server.md`: `KLENBA_BACKUP_KEY`, the hourly check, the 7 kept, and the extension. Verify a Miniflare test that `klenba admin backup` prints a name that the listing then shows, and check each documented command against the code.

## 3. Restoring on the Worker

- [x] 3.1 Add a dry run to both import calls, and the check and restore routes, each opening the backup on the Worker and running the import there (D5). Verify, under Miniflare:
  - a home `TestServer`'s export, sealed as a version 2 backup and planted, is checked without any change;
  - it is restored into an empty instance, and the report agrees;
  - the device's token then works, and the changes feed is as exported;
  - a restore into an instance with a user is refused, changing nothing;
  - a backup sealed with another key is refused as unreadable, changing nothing.
- [x] 3.2 Add `klenba admin restore-backup [name] [--check]` (D4): the listing, the check, and the restore with the comparison and the sign-out notice. Document restoring on Cloudflare in `docs/server.md` with D6's steps. Verify:
  - Miniflare tests of all three through the client's code;
  - `klenba admin --help` lists `backup` and `restore-backup`;
  - each documented command checked against the code.

## 4. CI

- [x] 4.1 Push, and verify all four CI jobs pass on the last pushed commit.

## 5. With the owner

- [x] 5.1 Deploy, and set `KLENBA_BACKUP_KEY` from the password manager. Then `klenba admin backup`, `restore-backup` to list it, and `restore-backup <name> --check`. Record the results here.

  Results, 2026-10-02:
  - The owner deployed (`schedule: 0 * * * *` on `api.klenba.app`). Before the key was set, `klenba admin restore-backup` said "No backups in the bucket yet": the home server's 7 in `klenba-local` were not counted. `klenba admin backup` said to set `KLENBA_BACKUP_KEY`.
  - The owner set the key from their password manager. `klenba admin backup` took `20261002T010102Z` (266.1 KiB), and the listing showed it.
  - `--check` opened it: 1 user, 1 invite, 1 device and 1 namespace (sequence value 178, 1.2 GiB, 164 entries, 178 revisions, 589 chunks). It then wrongly said the server was empty: every object already held exactly the backup, taken a minute before. Fixed in `13320a4`: the check now says the server already holds exactly what the backup does.
  - The owner deployed the fix. `--check` then said a restore here would be refused: the device's sync had since updated its row in the accounts, so the Worker no longer held exactly the backup. The "already holds exactly" answer is covered under Miniflare.
- [x] 5.2 A restore drill on a throwaway `cloudtest` deployment, with a throwaway backup key:
  1. `klenba admin invite drill`, then `klenba admin backup`;
  2. `npx wrangler delete --env cloudtest`, then deploy it again, and set both secrets;
  3. check that it starts empty (D6's open point);
  4. `klenba admin restore-backup <name>`, with the report agreeing, and `GET /v1/invites/<code>` answering for `drill`.

  Record the results here. Then delete the deployment and its bucket.

  Results, 2026-10-02:
  1. Created `klenba-test`, deployed `cloudtest`, and set a throwaway admin token and backup key. `klenba admin invite drill` worked, and the invite looks up as `drill`. `klenba admin backup` took `20261002T020235Z`, and `--check` said the Worker already holds exactly that backup.
  2. **An outage, about 11:31 to 11:40 ACST.** `env.cloudtest` inherited the top-level `routes`, so deploying it moved `api.klenba.app` onto the throwaway Worker, and deleting it then left the domain with no Worker (Cloudflare's error 1016). The owner's computer only waited meanwhile: no errors or sign-out in its log, and nothing written anywhere. The owner redeployed the live Worker, which took the domain back, and `wrangler.toml` now gives `cloudtest` `routes = []`.
  3. Deleting `klenba-cloudtest` removed its objects: deployed again, it answered 404 for the `drill` invite (design D6's open point). The backup stayed in `klenba-test`. Redeploying it touched no domain, and `api.klenba.app` kept answering from the live build.
  4. With both secrets set again, `restore-backup` listed the backup, and `--check` said the Worker was empty and could take it. The restore's report agreed ("0 users, 1 invite and 0 devices, as in the backup"), it ended with the sign-out notice, and the invite looked up as `drill` again.
  5. Then `klenba-cloudtest` was deleted (with no inherited domain this time; `api.klenba.app` kept answering from the live build), its one object and the `klenba-test` bucket deleted, and the throwaway admin token removed from the owner's keychain. The same day.
