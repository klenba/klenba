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

## Back up

Everything is in the data directory. To back it up consistently, stop the server
(or snapshot the filesystem) and copy the whole directory, including `server.key`.
The chunks are encrypted, but the directory still reveals how much each user stores,
so treat backups like the server itself.
