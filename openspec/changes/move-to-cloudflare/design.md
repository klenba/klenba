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
- **DNS:** `abeautifulplace.dev` is on Cloudflare. A wildcard record sends every name under it, `klenba` included, to `192.168.1.116`, with a 60-second TTL. A Workers custom domain makes a record of its own, which wins over the wildcard. Removing it hands the name back to the wildcard.
- **The owner:** one user and one signed-in device (`omarchy`), 1.2 GiB, in Australia (ACST), on the Workers Paid plan.
- **The client** keeps its device keys in the system keychain (`keystore.rs`). It reaches its account's server at the URL in its config, and accepts only HTTPS, except for localhost.

## Goals / Non-Goals

**Goals:**

- The owner's client carries on through the move without being touched: same URL, same device token, same cursors and history.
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
- **They go to the signed-in account's server, or to `--server <url>`.** The import needs that, because it goes to the Worker's `workers.dev` address while the account still points home.
- **The admin token is asked for on first use, without echo,** and kept in the keychain under the server's URL, beside the device keys. When the server refuses it (401), it is forgotten.
- **`import` sends the accounts, then each namespace,** printing progress. It then fetches the report and prints, namespace by namespace, whether the sequence value, usage and counts agree with the file. It ends non-zero if any differ.
- **The API client gains the admin calls,** so that the Worker's tests drive the same code the command does.

### D5. Deploying

- **wrangler is pinned in `crates/klenba-worker/package.json`,** beside Miniflare, and run as `npx wrangler` from there.
- **The owner logs in once, on their computer** (`npx wrangler login`). Every deploy is a command the owner confirms.
- **The production Worker, `klenba`:**
  - the home server's bucket as `CHUNKS`;
  - `KLENBA_ADMIN_TOKEN` as a secret, a random 64 hex digits (`openssl rand -hex 32`) kept in the owner's password manager;
  - reachable at its `workers.dev` address until the switch.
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
 deployed, imported nothing yet
   --> stop the home server (its sweep stops too)
   --> export (in a one-off container on its volume) --> import --> report agrees
   --> custom domain klenba.abeautifulplace.dev on the Worker; workers.dev off
   --> the client: status, then one small edit synced, and seen in its history
   --> wrong?  remove the custom domain (the wildcard sends klenba home), start the home server,
               and sign the client in again, so it starts from the home server's feed
   --> right, and stays right for a few days --> retire the home server
```

- **The home server stops before the export,** so nothing written after the snapshot is lost. That also stops its daily sweep, which would otherwise delete the Worker's new chunks: their records are not in its database.
- **A rollback costs the client a fresh sign-in.** Whatever it committed to the Worker in the window has moved its cursor past the home server's sequence value. Its folder keeps every file, so the new sign-in syncs them back up.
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

- **[The API is on the internet from the switch on]** → The throttling is stored, signup needs an invite, admin needs the token, and Cloudflare terminates TLS. The `workers.dev` address goes off at the switch.
- **[The client's DNS cache after the switch, or a rollback]** → The wildcard's TTL is 60 seconds. The check waits until `klenba.abeautifulplace.dev` resolves to Cloudflare from the owner's computer.
- **[A rollback after real use loses the Worker's new commits on the server]** → Only a short window is supported. Those files are still in the owner's folder, and a fresh sign-in uploads them again.
- **[No nightly backups until the next change]** → Durable Objects' 30-day point-in-time recovery covers mistakes, and the owner can export from the home server's volume until it is retired. The next change brings the backups back.
- **[An import route is a powerful write]** → It needs the admin token, writes only into empty objects, and is answered by the same body-first front door.
- **[Objects placed once]** → The location hint applies at creation. A misplaced object would need an export and a new deployment. Placement is checked at the test deployment.

## Migration Plan

D7 is the plan.
- **Before it:** the test deployment (D6), then the production deploy (D5), then the import into the still-empty Worker over `workers.dev`.
- **Rollback:** as in D7, for as long as the window lasts.
- **The home server:** it keeps its migrations and data, stopped. Restarting it is the way back.
