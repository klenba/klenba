# Proposal

## Why

The server is moving to Cloudflare in four changes. The first three built the Worker:
1. the namespace object;
2. accounts and the API's front door;
3. chunks in R2, cleanup alarms and waiting.

It now serves the whole API, and the shared suite shows it answering as the home server does. This is the fourth: the move itself.

Today klenba is reachable only at home. `klenba.abeautifulplace.dev` resolves, through the domain's wildcard record, to `192.168.1.116`, a private address. After the move it is reachable from anywhere, at `api.klenba.app`, runs without a server at home, and keeps its chunks where they already are, in R2.

## What Changes

- **A test deployment first.** A throwaway Worker, `klenba-test`, built with the test routes, with its own objects and its own R2 bucket.
  - The shared API suite and the Worker's own tests run against it, on Cloudflare itself rather than the local runtime.
  - Then it is deleted.
- **The real Worker, deployed.**
  - It uses the home server's R2 bucket, so no chunk is copied.
  - Its admin token is a Worker secret.
  - Its objects are placed in Oceania, near the owner.
  - It takes `api.klenba.app` as a custom domain, before the switch. The home server keeps `klenba.abeautifulplace.dev`, so no DNS record moves.
- **The data moves.**
  - `klenba-server admin export` writes everything the home server knows: users, devices (by their token hashes), invites, which user owns and mounts which namespace, the server secret, and every namespace's entries, revisions, chunk records, sequence value and usage.
  - `klenba admin import` loads it into an empty Worker, then compares what the Worker reports with the file.
  - The account carries over whole: the same password, recovery key, sequence values and history. A device that keeps its server's address stays signed in. The owner's computer, moving to the new address, signs in there once.
- **`klenba admin` in the client:** `invite`, `users`, `disable`, `enable` and `quota`, through the Worker's admin routes, as `klenba-server admin` does at home. It also has `import`. The admin token is entered once and kept in the system keychain.
- **The switch, with a short rollback window.**
  1. The home server is stopped, which also stops its daily sweep. That sweep would otherwise delete the Worker's new chunks, which its database does not know about.
  2. The data is exported and imported.
  3. The owner's computer signs in at `api.klenba.app`.
  4. One real round trip from it checks the Worker.
  5. If anything is wrong, the home server starts again, untouched, and the computer signs in there again.
  6. Once the owner is satisfied, the home server is retired, its volume kept a while longer.
- **Not here:** nightly encrypted backups on Cloudflare. They are the next change. Until then, Durable Objects' 30-day point-in-time recovery, and the export, cover the data.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `accounts`: login throttling takes the client's address from Cloudflare when the server runs there.
- `server-admin`:
  - user management through the Worker's admin routes and `klenba admin`;
  - moving a home server's data to the Worker.

## Impact

- `crates/klenba-server`: `admin export`.
- `crates/klenba-client`:
  - the `admin` commands;
  - admin calls in the API client;
  - the admin token in the keychain.
- `crates/klenba-worker`:
  - admin import routes;
  - the objects' location hint;
  - `wrangler.toml`'s production settings (bucket, custom domain) and a `cloudtest` environment;
  - wrangler pinned for deploying;
  - the test harness able to run against a deployed Worker.
- `crates/klenba-api-conformance`: a backend whose storage files cannot be read skips that check.
- `docs/server.md`: running klenba on Cloudflare, and moving to it.
- The owner's Cloudflare account: a test bucket, the Worker, its secret and custom domain.
- The owner's home server: stopped at the switch, retired after.
- Clients: nothing changes.
