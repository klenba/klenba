# Design

## Context

- **The Worker** (changes 1–3, and `test-the-worker-under-miniflare`):
  - it serves the whole `/v1` API and the admin routes;
  - it keeps the accounts in one Accounts object and each namespace in its own object, on their SQLite;
  - it keeps chunk bytes in R2 under the home server's keys;
  - its tests run under Miniflare;
  - `wrangler.toml` describes the deployed Worker, with a placeholder bucket name, and no domain yet.
- **The home server** (192.168.1.116, container `klenba`, volume `klenba-data`):
  - SQLite holds users, invites, devices, namespaces and mounts, and every namespace's entries, revisions, revision chunks and chunk records (with their blob names), plus each namespace's sequence value and usage;
  - its server secret is a file in the data directory;
  - its chunks are in R2, its bucket named in `~/klenba-server/klenba.env`;
  - `klenba-server admin` runs beside it, on the same volume;
  - its loop cleans up hourly and sweeps daily.
- **DNS:** `abeautifulplace.dev` is on Cloudflare. A wildcard record sends every name under it, `klenba` included, to `192.168.1.116`, with a 60-second TTL. The owner also has `klenba.app` on Cloudflare, with no records yet.
- **The owner:** one user and one signed-in device (`omarchy`), 1.2 GiB, in Australia (ACST), on the Workers Paid plan.
- **The client** keeps its device keys in the system keychain (`keystore.rs`). It reaches its account's server at the URL in its config, and accepts only HTTPS, except for localhost.

## Goals / Non-Goals

**Goals:**

- The owner's account carries over whole: the same password, recovery key, cursors and history. A device that keeps its server's address stays signed in, with the same token.
- Nothing is copied that is already in R2.
- The deployed Worker is tested on Cloudflare itself before it holds real data.
- A way back, for as long as nothing has been written to the Worker that matters.

**Non-Goals:**

- Nightly encrypted backups on Cloudflare: the next change.
- A way back after the rollback window: the export is one-way, home to Cloudflare.
- Shared folders, or any change to the API.

## Decisions

### D1. The export format, in `klenba-protocol`

- **One JSON document, versioned,** so that the server writes it, the client reads it, and the Worker imports it with the same types:

  ```text
  { version, exported_at,
    secret,                                  -- the server secret, hex
    accounts:   { users, invites, devices, owners: [{namespace, owner}], mounts },
    namespaces: [ { id, seq, usage_bytes, entries, revisions, chunks } ] }
  ```

- **Secrets stay as the database keeps them:** hashes of device tokens, auth keys and invite codes. Key bundles and metadata are encrypted. The one plain secret is the server secret, which gives unknown usernames their stable fake salts. So the file is written readable only by its owner, and deleted after the import.
- **Failed sign-ins are not exported:** the throttle starts over.
- **`parse_size` and `format_size` move from `klenba-server` to `klenba-core`,** for `klenba admin quota` and `users`.

### D2. `klenba-server admin export <file>`

- **It reads the database in one read transaction,** a consistent snapshot, and the server secret from the data directory.
- **It writes the file with mode 600.**
- **Meant to run with the server stopped,** as in the switch (D7). Anything written after the snapshot would not be in it.

### D3. Import on the Worker

- **Three admin routes, behind the admin token:**
  - `POST /v1/admin/import/accounts` writes users, invites, devices, namespaces, mounts and the server secret into the Accounts object;
  - `POST /v1/admin/import/namespace/<id>` writes one namespace's chunk records, revisions (whose chunks are then marked referenced), entries, sequence value and usage into its object;
  - `GET /v1/admin/import/report` answers each namespace's sequence value, usage and counts, and the account counts.
- **Each import is one call,** so it is whole or absent.
- **An object is imported only when it is empty.** One holding exactly what the file says is skipped. Anything else is refused, unchanged. So an import that stops halfway can simply be run again.
- **The rows go in through the Worker's own stores.** The accounts use `AccountTx`. The namespace's chunks, revisions and entries use `NamespaceTx`, and its sequence value and usage are set directly on the object's `state`, which `NamespaceTx` has no setter for. The report then reads back through the rules, as clients will.
- **Size:** a namespace's rows are one request. A household's are a few megabytes, well within a Worker's 100 MB. A larger one is refused with that said.

### D4. `klenba admin`

- **The commands are `invite`, `users`, `disable`, `enable`, `quota` and `import`,** with the same arguments and output as `klenba-server admin`.
- **They go to the signed-in account's server, or to `--server <url>`.** The import needs that, because it goes to the Worker while the account still points home.
- **The admin token is asked for on first use, without echo,** and kept in the keychain under the server's URL, beside the device keys. When the server refuses it (401), it is forgotten.
- **`import` sends the accounts, then each namespace,** printing progress. It then fetches the report and prints, namespace by namespace, whether the sequence value, usage and counts agree with the file. It ends non-zero if any differ.
- **The API client gains the admin calls,** so that the Worker's tests drive the same code the command does.

### D5. Deploying

- **wrangler is pinned in `crates/klenba-worker/package.json`,** beside Miniflare, and run as `npx wrangler` from there.
- **The owner logs in once, on their computer** (`npx wrangler login`). Every deploy is a command the owner confirms.
- **The production Worker, `klenba`:**
  - the home server's bucket as `CHUNKS`;
  - `KLENBA_ADMIN_TOKEN` as a secret, a random 64 hex digits (`openssl rand -hex 32`) kept in the owner's password manager;
  - its address is `api.klenba.app`, a custom domain, with `workers.dev` off. The name is new, so attaching it changes nothing at home, and it can be attached before the switch. The bare `klenba.app` stays free for a website.
- **Objects are placed near the owner.** Every stub is made with the location hint `oc` (Oceania). A hint applies only when an object is first created, and on production that is at the import.
- **The test deployment is `wrangler.toml`'s `cloudtest` environment:**
  - a Worker of its own (`klenba-cloudtest`), so its objects are its own;
  - built with the `conformance` feature;
  - its own bucket, `klenba-test`;
  - an admin token set as a secret for the run.

### D6. Testing on Cloudflare

- **The harness runs against a deployed Worker** when `KLENBA_WORKER_URL` is set, with `KLENBA_ADMIN_TOKEN`, instead of starting Miniflare. Everything else is unchanged: the shared suite, the Worker's tests and the failing case.
- **The stored-secrets check needs to read storage files, and Cloudflare's cannot be read.** `Backend::stored_files` returns none for such a backend, and the case then checks only what the API shows.
- **The run is recorded,** then the deployment and its bucket are deleted.

### D7. The switch, with a short rollback window

```text
 deployed at api.klenba.app, imported nothing yet; an image with `admin export` built at home
   --> stop the home server (its sweep stops too)
   --> export (in a one-off container on its volume) --> import --> report agrees
   --> the owner's computer: logout --force, login at https://api.klenba.app, sync,
       the imported copy of this device revoked; then one small edit synced, and seen in its history
   --> wrong?  start the home server, and sign the computer in at klenba.abeautifulplace.dev again
   --> right, and stays right for a few days --> retire the home server
```

- **A new address, so nothing in DNS moves.** The Worker answers at `api.klenba.app`, and the home server keeps `klenba.abeautifulplace.dev`. A device's config and keychain item are named after its server, so a new address is a new sign-in:
  - `klenba logout --force` stops its background sync, and removes its keys and sync state, keeping the folder;
  - `klenba login` at the new address signs in to the imported account, with the same password;
  - the first sync merges the folder with the Worker, and uploads nothing the Worker already has;
  - the imported record of the old sign-in is then revoked, with `klenba devices revoke`.
- **The export needs a new image.** The running one predates `admin export`. The new one is built from the home server's checkout under its own tag, `klenba-server:export`, so the container's image stays as the way back. The client is updated too, for `klenba admin`.
- **The home server stops before the export,** so nothing written after the snapshot is lost. That also stops its daily sweep, which would otherwise delete the Worker's new chunks: their records are not in its database.
- **Going back costs another sign-in,** at the old address. Whatever was committed to the Worker in the window is not on the home server. The folder keeps every file, so that sign-in uploads them again.
- **Retiring** removes the container and keeps the volume, and its backups in R2, for a month. The proxy host for `klenba` on the home network's proxy goes.

### D8. Tests

- **Export, then import, in one test,** in `klenba-worker` under Miniflare, with a home server in the same process (`klenba-server`'s `TestServer`, a dev-dependency). It runs: signup, a second device, commits and chunk records on the home server; export; `klenba admin import`'s code into the Worker. Then:
  - the same device token works on the Worker;
  - the changes and revision feeds, the sequence values and usage are the same;
  - chunks are reported as stored;
  - the report agrees;
  - a second import skips everything;
  - an import over a different user is refused.

  The bytes themselves are not moved by the import. The key format's own test covers them being found.
- **`klenba admin`'s calls run against the Worker,** under Miniflare: invite, users, disable, enable, quota. A refused token is forgotten, in the keystore's in-memory test mode.
- **Throttling on Cloudflare** is already the front door's (`CF-Connecting-IP`). The spec now says so.

## Risks / Trade-offs

- **[The API is on the internet from the deploy on]** → The throttling is stored, signup needs an invite, admin needs the token, and Cloudflare terminates TLS. The `workers.dev` address is off.
- **[A new address means signing in again]** → One computer, and the account is the imported one. Its folder keeps every file, and the first sync uploads only what the Worker lacks.
- **[A rollback after real use loses the Worker's new commits on the server]** → Only a short window is supported. Those files are still in the owner's folder, and a fresh sign-in uploads them again.
- **[No nightly backups until the next change]** → Durable Objects' 30-day point-in-time recovery covers mistakes, and the owner can export from the home server's volume until it is retired. The next change brings the backups back.
- **[An import route is a powerful write]** → It needs the admin token, writes only into empty objects, and is answered by the same body-first front door.
- **[Objects placed once]** → The location hint applies at creation. A misplaced object would need an export and a new deployment. Placement is checked at the test deployment.

## Migration Plan

D7 is the plan.
- **Before it:** the test deployment (D6), then the production deploy (D5) with its domain, then the import into the still-empty Worker.
- **Rollback:** as in D7, for as long as the window lasts.
- **The home server:** it keeps its migrations and data, stopped. Restarting it is the way back.
