# Running a klenba server

The server stores everything its users sync: end-to-end encrypted chunks and metadata
it cannot read. This guide covers installing it, configuring it, putting it behind a
reverse proxy, and managing users. It also covers running it on Cloudflare instead, and
moving a home server there. The protocol it speaks is in [protocol.md](protocol.md).

## Install

With Docker (recommended):

```sh
docker build -t klenba-server .
docker volume create klenba-data
docker run --rm -v klenba-data:/data klenba-server init
docker run -d --name klenba -v klenba-data:/data -p 127.0.0.1:8080:8080 klenba-server
```

The image runs as an unprivileged user, keeps everything under `/data`, and listens on
port 8080 inside the container. It checks its own health every 30 seconds with
`klenba-server health`, so `docker ps` shows it as healthy or unhealthy. Admin commands
run in the same container:
`docker exec klenba klenba-server admin users`. `docker stop klenba` stops it cleanly
within a few seconds: requests in flight finish, and clients waiting for changes are
answered at once.

From source, with the Rust toolchain from `rust-toolchain.toml`:

```text
cargo build --release -p klenba-server
target/release/klenba-server --help
```

## Initialize

```sh
klenba-server init
```

This creates the data directory with the database (`klenba.db`), a server secret
(`server.key`, readable only by its owner) and the chunk store (`chunks/`). Running it
again changes nothing. `serve` and the admin commands refuse to run until it has been
run.

## Configure

Settings come from a TOML file, given with `--config` or `KLENBA_CONFIG`, and each can
be overridden by an environment variable:

```toml
# /etc/klenba/klenba.toml
listen = "127.0.0.1:8080"        # KLENBA_LISTEN
data_dir = "/var/lib/klenba"     # KLENBA_DATA_DIR
trusted_proxies = ["127.0.0.1"]  # KLENBA_TRUSTED_PROXIES (comma-separated)
```

| Setting | Default | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:8080` | Address and port to serve HTTP on |
| `data_dir` | `data` | Where the database, secret and chunks live |
| `trusted_proxies` | none | Reverse proxies whose `X-Forwarded-For` header is believed |
| `chunk_store` | `disk` | Where chunk bytes are kept: `disk` (the data directory) or `s3` (a bucket) |
| `s3_endpoint` | none | The bucket's endpoint URL, HTTPS unless it is localhost (`s3` only) |
| `s3_bucket` | none | The bucket (`s3` only) |
| `s3_region` | `auto` | The region; `auto` for Cloudflare R2 (`s3` only) |
| `s3_access_key_id` | none | The access key ID (`s3` only) |
| `s3_secret_access_key_file` | none | A file holding the secret key (`s3` only) |
| `backup_key_file` | none | A file holding the backup key, which turns on daily backups to the bucket (`s3` only; see [Back up](#back-up)) |

The S3 secret key never goes in the config file, which refuses it: set
`KLENBA_S3_SECRET_ACCESS_KEY`, or name a file holding it with
`s3_secret_access_key_file`, which suits Docker secrets. The backup key is the same:
`KLENBA_BACKUP_KEY`, or a file named by `backup_key_file`.

An invalid setting stops the server at startup with an error naming it.

## Run

```text
klenba-server --config /etc/klenba/klenba.toml serve
```

The server applies any pending database migrations, then serves the API. `GET /v1/health`
answers 200 while the database is reachable. `klenba-server health`, with the same
settings, asks the server on this machine: it exits 0 when the server answers that it is
healthy, and 1 with the reason when it does not or does not answer within 5 seconds. A
server listening on every interface (`0.0.0.0` or `::`) is asked on the loopback one. Uploaded chunks that no commit ever uses
are removed after 24 hours; committed data is never removed by this version.

## Put it behind a reverse proxy

The server speaks plain HTTP and expects a reverse proxy to terminate TLS. Clients
refuse plain-HTTP servers other than `localhost`. Two things matter for the proxy:

- **Timeouts.** Clients hold a long-poll request open for up to 90 seconds (50 by
  default). The proxy's read timeout must be longer.
- **Body size.** Chunk uploads are up to 8 MiB + 58 bytes, and JSON bodies up to
  16 MiB. The proxy must allow at least 16 MiB.

List the proxy's address in `trusted_proxies`, so login throttling sees each client's
real address instead of the proxy's.

Caddy (no timeout or size limit to change by default):

```text
files.example.org {
    reverse_proxy 127.0.0.1:8080
}
```

nginx:

```text
server {
    listen 443 ssl;
    server_name files.example.org;
    # ssl_certificate ... ;

    client_max_body_size 17m;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_read_timeout 120s;
        proxy_request_buffering off;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
}
```

## Manage users

People join by invitation. Admin commands work directly on the data directory, and
they are safe to run while the server is serving: changes apply from its next request.

```sh
klenba-server admin invite bob
```

prints a one-time invite code, valid for 7 days, to give to Bob; his client uses it to
create his account. Usernames are 1 to 64 lowercase letters, digits, `.`, `-` and `_`.

Once Bob has signed up:

```sh
klenba-server admin users
klenba-server admin quota bob 50GiB
klenba-server admin quota bob unlimited
klenba-server admin disable bob
klenba-server admin enable bob
```

- `users` lists everyone with their status, storage used, quota and number of devices.
- `quota` takes a size (`500MB`, `50GiB`, or a number of bytes) or `unlimited`. Uploads
  that would exceed it are refused.
- `disable` blocks a user's logins and every request from their devices at once;
  `enable` lifts the block.

To remove a user for good, disable them first, then delete them:

```sh
klenba-server admin disable bob
klenba-server admin delete bob
```

`delete` removes the user, their devices, their invites and every folder and chunk they
own, and frees the username. It cannot be undone, and it refuses a user who is not
disabled. Backups taken before it still hold the data until they are replaced: the
newest 7 are kept, so it is gone from all of them 7 days later.

The admin cannot read anyone's files, and cannot reset a password: a user who loses
both their password and their recovery key loses their data. Users revoke their own
lost devices from their other devices.

## Keep chunks in a bucket

Chunks are nearly all the space a server uses. Instead of the data directory, the server
can keep them in an S3-compatible bucket: Cloudflare R2, Amazon S3 or MinIO. The database
and `server.key` stay in the data directory.

For Cloudflare R2:

1. In the Cloudflare dashboard, create an R2 bucket, such as `klenba`, and an R2 API token
   with Object Read & Write permission for that bucket. Note the access key ID, the
   secret access key, and the S3 endpoint, `https://<account id>.r2.cloudflarestorage.com`.
2. Configure the server:

   ```toml
   chunk_store = "s3"
   s3_endpoint = "https://<account id>.r2.cloudflarestorage.com"
   s3_bucket = "klenba"
   s3_access_key_id = "<access key id>"
   s3_secret_access_key_file = "/run/secrets/klenba_s3_secret"
   ```

   With Docker, pass the same settings as environment variables (`KLENBA_CHUNK_STORE=s3`,
   `KLENBA_S3_ENDPOINT`, `KLENBA_S3_BUCKET`, `KLENBA_S3_ACCESS_KEY_ID`), and the secret key
   as a Docker secret named by `KLENBA_S3_SECRET_ACCESS_KEY_FILE`, or in
   `KLENBA_S3_SECRET_ACCESS_KEY`.

A new server starts on the bucket straight away. A server that already has chunks moves
them first:

3. Back up the data directory (see below), and stop the server.
4. With the settings in place, move the chunks:

   ```sh
   klenba-server admin move-chunks
   ```

   It copies every chunk to the bucket and checks each copy, then switches the server to
   the bucket in one step. If it is interrupted, nothing has switched yet: run it again.
   With Docker, run it in a one-off container with the same volume and settings:
   `docker run --rm -v klenba-data:/data --env-file klenba.env klenba-server admin move-chunks`.
5. Start the server with the same settings, and check that a client can download and
   restore files.
6. The files in the data directory's `chunks/` are no longer used: delete them.

The server refuses to start with settings that point somewhere other than where its
chunks are, and says why. Once a day, it removes bytes that an interrupted upload left
behind in the bucket.

## Back up

A server whose chunks are in a bucket backs itself up to that bucket. Every day it
copies its database and `server.key`, encrypts them with a backup key only you hold, and
stores them under `backups/`, beside the chunks. With the chunks already encrypted, the
bucket then reveals nothing to anyone without your keys. A server whose chunks are on
disk is backed up by hand ([below](#without-a-bucket)).

### Turn backups on

1. Create a backup key:

   ```sh
   klenba-server admin backup-key
   ```

   It prints 64 hexadecimal digits. Keep a copy somewhere other than the server and its
   bucket, such as your password manager: without it no backup can be restored, and
   with it and the bucket anyone could read one.
2. Give the key to the server in a file named by `backup_key_file`, as you did the S3
   secret key, or in `KLENBA_BACKUP_KEY`. With Docker, write the file and make it
   readable only by the container's user:

   ```text
   docker run --rm klenba-server admin backup-key > backup_key
   sudo chown 10001 backup_key && sudo chmod 400 backup_key
   ```

   Then mount it with `-v "$PWD/backup_key:/run/secrets/backup_key:ro"` and set
   `KLENBA_BACKUP_KEY_FILE=/run/secrets/backup_key`.
3. Restart the server. It takes the first backup at once and logs its name, such as
   `20261001T030000Z`, the UTC time it was taken. From then on it checks every hour
   and takes a backup whenever the newest is more than a day old, so restarts never delay
   one. It keeps the 7 newest.

To take one now, even while the server runs:

```sh
klenba-server admin backup
```

With Docker: `docker exec klenba klenba-server admin backup`.

### Restore

List the backups, newest first:

```sh
klenba-server admin restore-backup
```

With the server stopped, restore one by its name:

```sh
klenba-server admin restore-backup 20261001T030000Z
```

- It checks the backup with the key, and the database inside it, before it changes
  anything. The current `klenba.db`, its journal files and `server.key` are moved aside
  as `klenba.db.replaced-<time>` and so on, never deleted.
- It works on an empty data directory. To rebuild a server on a new machine, give it
  the same settings (the bucket, its keys and the backup key), restore the newest
  backup, and start it. With Docker, run the restore in a one-off container with the new
  volume, the settings and the mounted key:
  `docker run --rm -v klenba-data:/data --env-file klenba.env -v "$PWD/backup_key:/run/secrets/backup_key:ro" klenba-server admin restore-backup 20261001T030000Z`.
- **Afterwards, every computer that synced since the backup was taken must sign out and
  in again** (`klenba logout`, then `klenba login`). The server has gone back to the
  time of the backup, and until then a computer can miss changes. Signing in again
  merges its folder with the server, uploading the files the server lost.
- Never start a restored server beside the old one on the same bucket. Each would
  clean the bucket from its own database and could delete the other's chunks. A restore
  replaces a server.

### Without a bucket

Everything is in the data directory. To back it up consistently, stop the server (or
snapshot the filesystem) and copy the whole directory, including `server.key`. The
chunks are encrypted, but the directory still reveals how much each user stores, so
treat backups like the server itself.

## Running on Cloudflare

Instead of on a machine of your own, klenba can run on Cloudflare as a Worker
(`crates/klenba-worker`). Accounts and folders are kept in Durable Objects, and chunks in
an R2 bucket. It needs the Workers Paid plan. Clients see the same API, so nothing
changes for them.

The computer you deploy from needs:

- the Rust toolchain from `rust-toolchain.toml`, and its WebAssembly target:
  `rustup target add wasm32-unknown-unknown`;
- `worker-build`: `cargo install --locked worker-build@0.8.7`;
- Node.js, and the pinned wrangler: `npm ci` in `crates/klenba-worker`.

Every command below runs in `crates/klenba-worker`.

### Deploy

`wrangler.toml` holds klenba's own production settings: the domain `api.klenba.app`, the
bucket `klenba-local`, and destinations that send logs to its PostHog project. The steps
below make it yours.

1. Log in to Cloudflare, once: `npx wrangler login`.
2. Name the bucket for chunks in `wrangler.toml`: `bucket_name`, under `[[r2_buckets]]`.
   For a new server, create one with `npx wrangler r2 bucket create <name>`. To move a
   home server in, use that server's bucket (its `s3_bucket`). Remove the two
   `destinations` lines under `[observability.logs]` and `[observability.traces]`
   ([Watch it on Cloudflare](#watch-it-on-cloudflare)).
3. For now, reach it at Cloudflare's own address: in `wrangler.toml`, set
   `workers_dev = true` and remove the `routes` line. Then deploy:

   ```sh
   npx wrangler deploy
   ```

   It builds the Worker, and prints its address, such as
   `https://klenba.<your subdomain>.workers.dev`. Wrangler warns that no environment
   was named: the production Worker is the top-level one, so that is right. Check it:
   `curl https://klenba.<your subdomain>.workers.dev/v1/health` answers
   `{"status":"ok","version":"<commit>"}`. Just after the first deploy, it may answer `error code: 1042`
   for a minute, while the new address spreads.
4. Give it an admin token. Create one with `openssl rand -hex 32`, keep it in your
   password manager, and set it as the Worker's secret:

   ```sh
   npx wrangler secret put KLENBA_ADMIN_TOKEN
   ```

   Paste the token when asked. Without it, the admin routes are not there.
5. Give it your domain, whose DNS Cloudflare must already serve. In `wrangler.toml`,
   put back `routes = [{ pattern = "<your domain>", custom_domain = true }]`, set
   `workers_dev = false`, and deploy again.
   Cloudflare makes the domain's DNS record and certificate. When you are moving a home
   server in at its own address, this is a step of the switch below, not now.

The Durable Objects are created in Oceania (`LOCATION` in `src/stubs.rs`). Elsewhere,
change it before the first deploy: an object stays where it was first created.

Login throttling sees each client's address as Cloudflare gives it: there is nothing to
configure. Backups need a key of yours: see [Back up on Cloudflare](#back-up-on-cloudflare).

### Releasing

A release deploys the Worker and publishes the client, from one version tag. Only the
project's owner releases, from the repository:

1. Set the new version in `Cargo.toml` (`[workspace.package]`), build once so
   `Cargo.lock` follows, commit to `main` and push. Wait for CI to pass.
2. Tag that commit with the version, signed, with the release notes as the tag's
   message (its first line is the version, then a blank line, then the notes), and push
   the tag. The tag comes first, never a GitHub release, which would make an unsigned
   tag and announce the version before anything is published:

   ```sh
   git tag -s v0.2.0
   git push origin v0.2.0
   ```

3. When the run CI starts for the tag has passed, make the GitHub release from the tag,
   with its notes:

   ```sh
   gh release create v0.2.0 --verify-tag --title v0.2.0 \
     --notes "$(git tag -l --format='%(contents:body)' v0.2.0)"
   ```

CI then runs the whole suite on the tagged commit, and goes on only if it passes:

1. It checks the tag is `v` and the workspace version, on a commit in `main`.
2. It deploys the Worker, and waits until `https://api.klenba.app/v1/health` reports
   the tagged commit. If it never does, nothing else is published.
3. It builds the client: one universal executable for macOS, and static ones for Linux
   on x86_64 and aarch64.
4. It publishes to `https://dl.klenba.app` (the R2 bucket `klenba-downloads`): the
   tarballs and `SHA256SUMS`, then the apt, dnf and pacman repositories, all signed with
   the release key.
5. It installs the new version from those repositories in clean Debian, Ubuntu, Fedora
   and Arch containers, as [the client guide](client.md#install) shows.
6. Last, it updates the Homebrew formula in the GitHub tap `klenba/homebrew-klenba`.

A release that fails part way can be finished: run its failed jobs again from the run's
page on GitHub. Each step overwrites what it publishes, so nothing is left half done.

To undo a bad Worker, roll it back to the version before (`npx wrangler rollback`), or
release a fixed version. Package managers never move to an older version by themselves,
so a bad client is fixed by releasing a newer one.

A deploy by hand (`npx wrangler deploy`) is for emergencies only: it ships whatever the
checkout holds, which the next release then replaces.

What a release needs set up once, on Cloudflare and GitHub, is in
[release-setup.md](release-setup.md).

### What is deployed

The Worker answers which commit it was built from:

```sh
curl https://api.klenba.app/v1/health
```

`{"status":"ok","version":"8c57aad"}` means commit `8c57aad` is live, and
`git log 8c57aad..main` lists what isn't deployed yet. A `-dirty` version was deployed
from a checkout with uncommitted changes, so it is more than that commit: deploy from a
clean one. `klenba status` shows the same version, next to its own.

### Manage users with `klenba admin`

`klenba admin` does what `klenba-server admin` does, from any computer with the client,
through the server's admin routes:

```sh
klenba admin invite bob
klenba admin users
klenba admin quota bob 50GiB
klenba admin disable bob
klenba admin enable bob
klenba admin delete bob
```

The commands work as in [Manage users](#manage-users). They go to the server this
computer is signed in to, or to the one named with `--server`. The first time, they ask
for the admin token, and keep it in the system keychain under the server's address. If
the server refuses it, it is forgotten, and the next command asks again.

The Worker also takes two narrower tokens, for programs that run beside it and should
not hold the admin token. Each is a secret, set like the admin token, and opens only its
own routes; the admin token opens all of them:

| Secret | Opens |
| --- | --- |
| `KLENBA_PROVISIONING_TOKEN` | creating invites, listing users and setting quotas |
| `KLENBA_DELETION_TOKEN` | disabling and deleting users |

```sh
npx wrangler secret put KLENBA_PROVISIONING_TOKEN
npx wrangler secret put KLENBA_DELETION_TOKEN
```

Backups and imports need the admin token. Without a token that could open a route, the
route is not there. Neither narrower token can read anyone's files, as the admin token
cannot.

### Back up on Cloudflare

The Worker backs itself up to its chunk bucket, as a home server does
([Back up](#back-up)). Every hour it checks, and takes a backup when there is none or
the newest is more than a day old:

- everything its objects hold, and the server secret, sealed with your backup key. Each
  folder is copied as it was when its copy began, so files that sync while a backup runs
  wait for the next one. Uploads that were never committed are left out, as the Worker
  removes them anyway;
- copied in pieces, each sealed and stored as it comes, so a backup works whatever the
  size of your data;
- stored under `backups/` as `<UTC time>.klenba-worker-backup`, such as
  `20261003T030000Z.klenba-worker-backup`;
- the 7 newest kept.

A home server's backups in the same bucket end in `.klenba-backup`. The Worker neither
counts nor removes them, and a home server never lists the Worker's.

To turn backups on, give the Worker your backup key as a secret:

```sh
npx wrangler secret put KLENBA_BACKUP_KEY
```

Use the key in your password manager: a home server you moved in has one already.
Otherwise, create one with `klenba-server admin backup-key`, which needs no settings
(`docker run --rm klenba-server admin backup-key`), and keep it in your password manager.

The first backup comes at the next hourly check. To take one now:

```sh
klenba admin backup
```

It prints the backup's name. Without the key, the Worker takes no backups, and
`klenba admin backup` says so.

Each hourly check that takes a backup logs `backed up as <name> (<size> bytes)`, and one
that fails logs `a backup failed (…)` with the reason, then tries again an hour later
([Watch it on Cloudflare](#watch-it-on-cloudflare)). A day with no `backed up as` line is
worth a look. A failed backup stores nothing, so `klenba admin restore-backup` lists only
backups that are whole.

### Restore on Cloudflare

A backup is restored only into a Worker that holds nothing, so a restore never mixes
with live data. To get one, you delete the Worker and deploy it again. Its objects go
with it, but the bucket, with every chunk and backup, stays. Restoring is for when the
Worker's data is lost or broken: a file deleted by mistake comes back with `klenba
restore` instead.

1. List the backups, newest first:

   ```sh
   klenba admin restore-backup
   ```

2. Check the one to restore, usually the newest:

   ```sh
   klenba admin restore-backup 20261003T030000Z --check
   ```

   It opens the backup on the Worker with its key, reads it through to its end, says
   when it was taken and what it holds, and changes nothing. On the running Worker, it
   also says that a restore there
   would be refused, as it holds other data, or, if nothing has changed since the backup,
   that it already holds exactly that. A backup that does not open is found now, while
   the data is still there.
3. Delete the Worker: `npx wrangler delete`. This removes its objects and its domain.
4. Deploy it again, fresh and empty: `npx wrangler deploy`. Its domain comes back from
   `wrangler.toml`.
5. Set both secrets again, from your password manager:

   ```sh
   npx wrangler secret put KLENBA_ADMIN_TOKEN
   npx wrangler secret put KLENBA_BACKUP_KEY
   ```

6. Restore:

   ```sh
   klenba admin restore-backup 20261003T030000Z
   ```

   It refuses, changing nothing, if the Worker holds anything, or if the backup does not
   open with its key. Otherwise it restores each folder piece by piece, and the accounts
   last. It then compares what the Worker holds with the backup, namespace by namespace,
   and says when the backup was taken.

   If it was interrupted, run it again: it carries on, and what is already there is
   skipped. Until it finishes, no computer can sign in, so none can sync with a
   half-restored server. A backup that turns out to be altered or cut short is refused
   at the piece where that shows. To try another one, delete and deploy the Worker again
   first.
7. **Every computer that synced since the backup was taken must sign out and in again**
   (`klenba logout`, then `klenba login`), as after a home server's restore.

### Watch it on Cloudflare

Cloudflare keeps the Worker's logs and traces for 7 days, in your account
(`[observability]` in `wrangler.toml`). Find them in the dashboard, under Workers &
Pages → klenba → Observability:

- **Logs**: the Worker's own lines, such as backups and errors, and Cloudflare's log of
  each request, with its outcome and CPU time.
- **Traces**: each request, with the time it spent in each call to a Durable Object and
  to the bucket.

The Worker adds one line for each request to the API, as JSON, which the dashboard can
filter and group by:

```json
{"route":"commit","method":"POST","status":200,"ms":34}
```

`route` names the route, the same for every request to it, or `not_found`. `ms` is how
long the answer took: a Worker's clock moves only while it waits, so this is the time
spent on its objects and the bucket, and Cloudflare's own request log has the CPU time.
The line never holds the path, the client's address, a token or a username.

Cloudflare's own request logs and traces do keep each request's address. Cloudflare
replaces the parts of it that look like IDs with `REDACTED`, which covers the IDs of folders
and chunks and a real invite code, but keeps the rest whole: the user an admin command
names, or a mistyped invite code. They also keep each client's user agent, approximate
location (city) and network. File names, contents and keys never appear: they are
encrypted, inside request bodies.

`npx wrangler tail` shows the same lines live, as they come.

The production Worker also sends its logs and traces to a PostHog project, over
OpenTelemetry, for charts of requests, latency and errors per route over time. Cloudflare
sends them through two destinations in the account's Observability settings,
`posthog-logs` and `posthog-traces`, which hold the project's token
([release-setup.md](release-setup.md)). `wrangler.toml` only names them. Without those
destinations, as on a server of your own, remove the two `destinations` lines before
deploying. The `cloudtest` Worker sends nothing.

PostHog receives what Cloudflare keeps, as above: request lines, request addresses with
their IDs redacted, and Cloudflare's details of each request, such as the client's user
agent and location. It never receives a token, a password, or anything from a request
body.

### Test it on Cloudflare first

`wrangler.toml`'s `cloudtest` environment is a throwaway Worker, `klenba-cloudtest`, with
the test routes, objects of its own and a bucket of its own, `klenba-test`. The Worker's
tests run against it as they do under Miniflare:

```sh
npx wrangler r2 bucket create klenba-test
npx wrangler deploy --env cloudtest
openssl rand -hex 32
npx wrangler secret put KLENBA_ADMIN_TOKEN --env cloudtest
openssl rand -hex 32
npx wrangler secret put KLENBA_BACKUP_KEY --env cloudtest
export KLENBA_WORKER_URL=https://klenba-cloudtest.<your subdomain>.workers.dev
export KLENBA_ADMIN_TOKEN=<the first value from openssl>
export KLENBA_BACKUP_KEY=<the second value from openssl>
cargo test -p klenba-worker --test admin --test api --test backup --test import --test workerd -- --ignored
cargo test -p klenba-worker --test failing_case -- --ignored
```

Both values are throwaway: they go with the Worker. The test routes answer only
requests that carry the admin token in an `X-Klenba-Test-Token` header, as the tests'
requests do; to anyone else they are not there. Until the admin token is set, nothing
can use them.

The failing case runs last, on its own, because it makes the Worker panic. Afterwards,
delete the Worker with `npx wrangler delete --env cloudtest`. Then empty the bucket in the
dashboard, and delete it with `npx wrangler r2 bucket delete klenba-test`.

## Moving from a home server

A home server's data moves to the Worker without clients noticing: the same address,
the same signed-in devices, the same history. The chunks stay where they are, because
the Worker uses the home server's bucket, under the same names. So the home server must
keep its chunks in an R2 bucket ([Keep chunks in a bucket](#keep-chunks-in-a-bucket)).

First, deploy the Worker on the home server's bucket, with an admin token: steps 1 to 4
of [Deploy](#deploy). Leave your domain pointing at the home server. Then switch:

1. Stop the home server: `docker stop klenba`. That also stops its daily cleaning of the
   bucket, which would delete the chunks the Worker adds, since its database does not
   know about them.
2. Export everything it holds, with the same volume and settings as the server. Then
   take the file out of the volume, readable only by you:

   ```sh
   docker run --rm -v klenba-data:/data --env-file klenba.env klenba-server admin export /data/klenba-export.json
   (umask 077; docker run --rm -v klenba-data:/data --entrypoint cat klenba-server /data/klenba-export.json > klenba-export.json)
   docker run --rm -v klenba-data:/data --entrypoint rm klenba-server /data/klenba-export.json
   ```

   Without Docker: `klenba-server admin export klenba-export.json`. The file holds the
   server secret, so keep it private.
3. Copy the file privately (for example with `scp`) to a computer with the klenba
   client. Import it into the Worker, at its `workers.dev` address:

   ```sh
   klenba admin import klenba-export.json --server https://klenba.<your subdomain>.workers.dev
   ```

   It sends the accounts, then each namespace. Then it compares what the Worker holds
   with the file, namespace by namespace, and fails if anything differs. It imports only
   into an empty Worker, and skips what is already there, so an interrupted import can
   be run again. Delete the file afterwards.
4. Move your domain to the Worker: step 5 of [Deploy](#deploy). A custom domain needs
   the name free. If your domain has a DNS record of its own pointing at the home
   server, delete it first; a wildcard record does not count.
5. Once the name resolves to Cloudflare, check from a computer that syncs: `klenba
   status`, then change a small file and see the change in `klenba history`.

If something is wrong, go back while you can:

1. Remove the custom domain. In the Cloudflare dashboard, open Workers & Pages, then
   `klenba`, Settings, Domains & Routes, and remove the domain. Re-create the DNS record
   you deleted in step 4, if you did.
2. Start the home server: `docker start klenba`. Its data is as it was at step 1.
3. On every computer that synced with the Worker, run `klenba logout`, then `klenba
   login`. The server has gone back to before the switch. Signing in again merges each
   folder with it, and uploads what it does not have.

The way back is for the first days only. Anything written to the Worker since the
switch is not on the home server.

### To a new address

The Worker can take a new address instead, such as `api.example.org`, while the home
server keeps its own. Then nothing in DNS moves, but each computer signs in again at
the switch, because its settings and keys are named after its server's address.

- Give the Worker its domain straight away: step 5 of [Deploy](#deploy). Nothing at home
  uses the new name.
- In step 3, import at the new address.
- Instead of steps 4 and 5, on each computer:

  ```sh
  klenba logout --force
  klenba login https://api.example.org <username>
  klenba sync
  klenba start
  ```

  The account is the imported one, with the same password and recovery key. The first
  sync merges the folder with the Worker, and uploads only what the Worker lacks. The
  computer's old sign-in came over with the account, and still shows in `klenba
  devices`: revoke it there.
- To go back, start the home server, and sign each computer in at its old address again.

Once everything has worked for a few days, retire the home server. Remove its
container (`docker rm klenba`) and its reverse proxy's site. Keep its volume, and its
backups in the bucket, for a month.
