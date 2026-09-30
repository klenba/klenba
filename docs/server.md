# Running a klenba server

The server stores everything its users sync: end-to-end encrypted chunks and metadata
it cannot read. This guide covers installing it, configuring it, putting it behind a
reverse proxy, and managing users. The protocol it speaks is in
[protocol.md](protocol.md).

## Install

With Docker (recommended):

```sh
docker build -t klenba-server .
docker volume create klenba-data
docker run --rm -v klenba-data:/data klenba-server init
docker run -d --name klenba -v klenba-data:/data -p 127.0.0.1:8080:8080 klenba-server
```

The image runs as an unprivileged user, keeps everything under `/data`, and listens on
port 8080 inside the container. Admin commands run in the same container:
`docker exec klenba klenba-server admin users`.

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

The S3 secret key never goes in the config file, which refuses it: set
`KLENBA_S3_SECRET_ACCESS_KEY`, or name a file holding it with
`s3_secret_access_key_file`, which suits Docker secrets.

An invalid setting stops the server at startup with an error naming it.

## Run

```text
klenba-server --config /etc/klenba/klenba.toml serve
```

The server applies any pending database migrations, then serves the API. `GET /v1/health`
answers 200 while the database is reachable. Uploaded chunks that no commit ever uses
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

Everything is in the data directory, apart from the chunks when they are in a bucket.
To back it up consistently, stop the server (or snapshot the filesystem) and copy the
whole directory, including `server.key`. The chunks are encrypted, but the directory
still reveals how much each user stores, so treat backups like the server itself.
