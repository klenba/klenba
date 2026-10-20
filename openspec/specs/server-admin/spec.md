# server-admin Specification

## Purpose
Defines how an operator installs, configures and runs a klenba server and manages its users from the host, without any admin interface exposed over the network.

## Requirements

### Requirement: Initialization
`klenba-server init` SHALL create the data directory, the database with all migrations applied, and a 32-byte random server secret readable only by its owner. Running it on an already initialized data directory SHALL leave the existing secret and data untouched.

#### Scenario: Fresh install
- **WHEN** `init` runs on an empty data directory
- **THEN** it contains the database and a server secret file with owner-only permissions

#### Scenario: Run twice
- **WHEN** `init` runs on an initialized data directory
- **THEN** the server secret and all data are unchanged

### Requirement: Serving
`klenba-server serve` SHALL apply any pending database migrations and then serve the HTTP API on the configured address, which SHALL default to `127.0.0.1:8080`. `GET /v1/health` SHALL return 200 while the server can reach its database. The server SHALL speak plain HTTP and expect TLS to be terminated by a reverse proxy.

#### Scenario: Health check
- **WHEN** the server is running with a reachable database
- **THEN** `GET /v1/health` returns 200

#### Scenario: Not initialized
- **WHEN** `serve` runs on a data directory that was never initialized
- **THEN** it exits with an error telling the operator to run `init`

### Requirement: Configuration
The server SHALL read its settings from a TOML file: the listen address, the data directory, the list of trusted proxy addresses, the chunk store (`disk`, the default, or `s3`) and, for `s3`, the endpoint, bucket, region (default `auto`) and access key ID. An environment variable `KLENBA_<SETTING>` SHALL override the corresponding file setting. The S3 secret key SHALL come only from `KLENBA_S3_SECRET_ACCESS_KEY` or from a file named by the `s3_secret_access_key_file` setting; a config file that contains the secret key itself SHALL be refused. The backup key SHALL likewise come only from `KLENBA_BACKUP_KEY` or from a file named by the `backup_key_file` setting, and a config file that contains the backup key itself SHALL be refused. A backup key SHALL be 64 hexadecimal digits, surrounding whitespace ignored. With the `s3` store, a missing endpoint, bucket, access key ID or secret key, or an endpoint that is plain HTTP to anything but localhost, SHALL be an invalid setting. A backup key that is malformed or unreadable, or one given without the `s3` store, SHALL be an invalid setting. An invalid setting SHALL stop the server at startup with an error naming the setting.

#### Scenario: Environment override
- **WHEN** the file sets the listen address and `KLENBA_LISTEN` sets a different one
- **THEN** the server listens on the address from `KLENBA_LISTEN`

#### Scenario: Invalid setting
- **WHEN** the listen address is not a valid socket address
- **THEN** the server exits at startup with an error naming the listen address setting

#### Scenario: A bucket setting missing
- **WHEN** the chunk store is `s3` and no bucket is set
- **THEN** the server exits at startup with an error naming the bucket setting

#### Scenario: A secret in the config file
- **WHEN** the config file contains the S3 secret key
- **THEN** the server exits at startup with an error naming that setting and saying where the secret belongs

#### Scenario: A backup key in the config file
- **WHEN** the config file contains the backup key
- **THEN** the server exits at startup with an error naming that setting and saying where the key belongs

#### Scenario: A backup key without a bucket
- **WHEN** a backup key is set and the chunk store is `disk`
- **THEN** the server exits at startup with an error naming the backup key setting and saying backups need the `s3` store

#### Scenario: A malformed backup key
- **WHEN** the file named by `backup_key_file` does not hold 64 hexadecimal digits
- **THEN** the server exits at startup with an error naming `backup_key_file`

### Requirement: Invites
`klenba-server admin invite <username>` SHALL reserve a user ID and a namespace ID for the username and print a one-time invite code that expires after 7 days. Usernames SHALL be 1 to 64 characters of lowercase letters, digits, `.`, `-` and `_`. A username that belongs to an existing user or to an unexpired unused invite SHALL be refused.

#### Scenario: Invite a new user
- **WHEN** the admin invites `bob`
- **THEN** an invite code is printed and `GET /v1/invites/{code}` returns username `bob`

#### Scenario: Username taken
- **WHEN** the admin invites a username that already has an account
- **THEN** the command fails and no invite is created

#### Scenario: Invalid username
- **WHEN** the admin invites `Bob Smith`
- **THEN** the command fails, explaining the allowed characters

### Requirement: User management
`klenba-server admin users` SHALL list every user with their status, usage, quota and number of devices. `admin disable <username>` SHALL block all of that user's logins and authenticated requests with 403, and `admin enable <username>` SHALL lift the block. `admin quota <username> <size|unlimited>` SHALL set or remove the user's quota. These commands SHALL work while the server is running, and their effects SHALL apply from the server's next request.

#### Scenario: Disable while serving
- **WHEN** the admin disables a user while the server is running
- **THEN** that user's next request returns 403 without restarting the server

#### Scenario: Set a quota
- **WHEN** the admin sets a 10 GiB quota for a user
- **THEN** `admin users` shows it and uploads beyond it are refused

### Requirement: Container image
The repository SHALL include a Dockerfile that builds the server into an image that runs as a non-root user, keeps all data under `/data`, and listens on port 8080 on all interfaces inside the container. The image SHALL check its own health with `klenba-server health` every 30 seconds.

#### Scenario: Run in a container
- **WHEN** the image is run with a volume mounted at `/data` and `init` has been run in it
- **THEN** the server serves the API on port 8080 and writes nothing outside `/data`

#### Scenario: Healthy
- **WHEN** the container has run for a minute with its database reachable
- **THEN** `docker ps` shows it as healthy

### Requirement: Chunk store in use
The server SHALL record which store its chunks are in, and SHALL refuse to start when the configured store is a different one, saying where the chunks are and how to move them. A server with no chunks SHALL start on whichever store is configured, and record it. Upgrading a server from before this requirement SHALL record the data directory.

#### Scenario: Configured for a bucket, chunks on disk
- **WHEN** a server whose chunks are in its data directory is started with the `s3` store
- **THEN** it exits with an error naming `klenba-server admin move-chunks`, and nothing changes

#### Scenario: A new server on a bucket
- **WHEN** a server with no chunks yet is started with the `s3` store
- **THEN** it starts, records the bucket, and keeps new chunks there

### Requirement: Moving chunks to a bucket
`klenba-server admin move-chunks` SHALL copy every chunk in the data directory to the configured bucket, check each copy, and then switch the server to the bucket in one step. It SHALL refuse while the server is running. An interrupted move SHALL leave the server using its data directory, as before the move, and running the command again SHALL complete it without leaving extra copies in the bucket. The chunk files in the data directory SHALL be left in place for the operator to remove.

#### Scenario: A move
- **WHEN** an operator stops the server, configures the bucket, runs `move-chunks` and starts the server
- **THEN** every chunk downloads from the bucket, byte for byte, and the chunk files are still in the data directory

#### Scenario: An interrupted move
- **WHEN** `move-chunks` is interrupted after copying some chunks
- **THEN** the server still starts on its data directory, and a second run completes the move

#### Scenario: The server is running
- **WHEN** an operator runs `move-chunks` while `serve` is running on the same data directory
- **THEN** the command refuses, saying to stop the server first, and nothing changes

### Requirement: Backup key
`klenba-server admin backup-key` SHALL print a new random 256-bit backup key as 64 hexadecimal digits, alone on standard output, so that it can be redirected into a file, and SHALL say on standard error to keep a copy somewhere other than the server and the bucket. It SHALL need no configuration and change nothing.

#### Scenario: A new key
- **WHEN** the admin runs `admin backup-key` twice
- **THEN** each prints a different line of 64 hexadecimal digits, and a server given either as its backup key starts

### Requirement: Database backups
A server with a backup key SHALL back up its database and its server secret to its chunk bucket, under `backups/`, one object per backup named after the UTC time it was taken. While serving, it SHALL check every hour and take a backup whenever there is none or the newest is more than a day old, starting at startup, so that restarts never delay a backup. A backup SHALL be a consistent copy of the database taken while the server runs, and SHALL be checked as a sound database before it is stored. Each backup SHALL be encrypted and authenticated with the backup key, bound to its own name and time: without the key it SHALL reveal nothing but its size, and a backup that was altered, or renamed to pass as another, SHALL be refused on restore. After a backup is stored, all but the 7 newest backups SHALL be removed; a failed backup SHALL remove nothing, and SHALL be logged and tried again at the next hourly check. `klenba-server admin backup` SHALL take a backup at once, including while the server runs, and print its name. A server without a backup key SHALL take no backups.

#### Scenario: The first day
- **WHEN** a server with a backup key and no backups starts
- **THEN** it stores one backup under `backups/` without waiting a day

#### Scenario: A restart
- **WHEN** a server whose newest backup is 23 hours old restarts and serves for two more hours
- **THEN** it takes no backup at startup, and takes one new backup at the first hourly check after the newest is more than a day old

#### Scenario: Seven are kept
- **WHEN** an eighth backup is stored
- **THEN** the oldest is removed and the 7 newest remain

#### Scenario: The bucket is unreachable
- **WHEN** a backup is due and the bucket cannot be reached
- **THEN** the failure is logged, no existing backup is removed, and the next hourly check tries again

#### Scenario: Without the key
- **WHEN** someone with only the bucket reads a backup object
- **THEN** it contains no readable database content, usernames or file metadata

#### Scenario: On demand
- **WHEN** the admin runs `admin backup` while the server is running
- **THEN** a new backup is stored, its name printed, and the server keeps serving

### Requirement: Restoring a backup
`klenba-server admin restore-backup` SHALL list the backups in the bucket, newest first, with when each was taken and its size. `admin restore-backup <name>` SHALL restore that backup into the data directory, refusing while the server is running. Before changing anything it SHALL fetch the backup, check it with the backup key and check the database inside it; a backup that fails any check SHALL change nothing. It SHALL then move the current database, its journal files and the server secret aside under names that say when they were replaced, rather than delete them, and put the backup's database and secret in their place, the secret readable only by its owner. It SHALL work on a data directory that is empty or was never initialized, so that a server can be rebuilt on a new machine from its bucket and backup key alone. The restored server SHALL start on the same chunk bucket and serve every file committed before the backup. Having restored, the command SHALL say when the backup was taken and that every computer that synced since then must sign out and in again.

#### Scenario: A new machine
- **WHEN** the admin configures an empty data directory with the old server's bucket and backup key, runs `restore-backup` with the newest backup's name and starts the server
- **THEN** the server starts and every file committed before that backup downloads byte for byte

#### Scenario: Listing
- **WHEN** the admin runs `restore-backup` without a name
- **THEN** it lists every backup, newest first, and changes nothing

#### Scenario: The wrong key
- **WHEN** the admin restores a backup with a different backup key
- **THEN** the command fails saying the backup cannot be read with this key, and the data directory is unchanged

#### Scenario: The server is running
- **WHEN** the admin runs `restore-backup <name>` while `serve` is running on the same data directory
- **THEN** the command refuses, saying to stop the server first, and nothing changes

#### Scenario: Nothing is lost
- **WHEN** a backup is restored over a data directory that has a database and a secret
- **THEN** those files are still in the data directory under new names that say when they were replaced

#### Scenario: Computers are told to start afresh
- **WHEN** a backup is restored
- **THEN** the command prints when the backup was taken and says every computer that synced since then must sign out and in again

### Requirement: Admin on Cloudflare
The server on Cloudflare SHALL offer the admin operations as HTTP routes under `/v1/admin/`: invite a user, list users, disable and enable a user, and set a quota, with the same rules and results as `klenba-server admin invite`, `users`, `disable`, `enable` and `quota`. Each route SHALL require the admin token, a secret set on the deployment, sent as `Authorization: Bearer <token>`. A missing or wrong token SHALL get 401. Without an admin token set, every admin route SHALL answer 404.

`klenba admin invite`, `users`, `disable`, `enable` and `quota` SHALL call these routes on the server of the account the computer is signed in to, or on a server named with `--server`. The first use SHALL ask for the admin token and keep it in the system keychain, beside the account's keys. A token the server refuses SHALL be forgotten, and asked for again next time.

#### Scenario: Invite through the client
- **WHEN** the owner runs `klenba admin invite bob` with the right admin token
- **THEN** an invite code is printed, and `GET /v1/invites/{code}` returns username `bob`

#### Scenario: Wrong token
- **WHEN** an admin route is called with a wrong token
- **THEN** it answers 401 and changes nothing

#### Scenario: No token set
- **WHEN** the deployment has no admin token
- **THEN** every admin route answers 404

### Requirement: Moving to Cloudflare
`klenba-server admin export <file>` SHALL write everything the server's database holds, and its server secret, to a file readable only by its owner:
- users, invites and devices, with secrets only as the hashes the database keeps;
- which user owns and mounts each namespace;
- each namespace's entries, revisions, chunk records, sequence value and usage.

`klenba admin import <file>` SHALL load such a file into a server on Cloudflare whose accounts and namespaces are all empty, and refuse otherwise, changing nothing. After an import, the server SHALL answer every API request as the exported server did: the same devices are signed in, the same feeds and sequence values are returned, and the same chunks are found where their records say. `import` SHALL then compare, for each namespace, the sequence value, usage and counts the server reports with those in the file, and say whether they agree.

#### Scenario: A device carries on
- **WHEN** a home server is exported, the file imported into an empty Worker, and a client signed in to the home server is pointed at the Worker
- **THEN** its device token still works, and its changes feed continues from its cursor with nothing missing or repeated

#### Scenario: Not over existing data
- **WHEN** an import is run against a Worker that already has a user
- **THEN** it is refused, and the Worker is unchanged

### Requirement: Backups on Cloudflare
A server on Cloudflare with a backup key SHALL back up everything it holds to its chunk bucket, under `backups/`, one object per backup named after the UTC time it was taken:
- users, invites and devices, with secrets only as the hashes it keeps;
- which user owns and mounts each namespace;
- each namespace's entries, revisions, sequence value, and the records of the chunks its revisions use, with the usage they add up to;
- the server secret.

The records of chunks that no committed revision uses, left by uploads never committed, SHALL not be in the backup.

Its backups SHALL end in an extension of their own, different from the home server's. The accounts SHALL be copied as they were at one moment, then each namespace they name as it was at one moment. A namespace added after the accounts were copied SHALL not be in the backup. Changes committed to a namespace while it is being copied SHALL not be in the backup.

A backup SHALL succeed whatever the number of entries, revisions and chunks the server holds, within the limits of the bucket. No single step SHALL hold a whole namespace at once. While a backup is taken, every namespace SHALL keep answering its devices' requests.

The server SHALL check every hour, and take a backup whenever there is none of its own or the newest is more than a day old. Each backup SHALL be encrypted and authenticated with the backup key, bound to its own name and time. Without the key it SHALL reveal nothing but its size. A backup that was altered, renamed to pass as another, cut short, or had any part of it removed, repeated or moved SHALL be refused.

After a backup is stored, all but the 7 newest of the server's own backups SHALL be removed. Other objects under `backups/`, the home server's backups among them, SHALL be left alone. A failed backup SHALL store nothing and remove nothing, and SHALL be tried again at the next hourly check. Each backup the hourly check takes SHALL be logged with its name and size, and each failure with its reason.

The backup key SHALL be one that `klenba-server admin backup-key` prints, set as a secret on the deployment. `klenba admin backup` SHALL take a backup at once and print its name. A server without a backup key SHALL take no backups, and `klenba admin backup` SHALL then fail, saying the key is not set.

#### Scenario: The first check
- **WHEN** a server on Cloudflare with a backup key and no backups of its own runs its hourly check
- **THEN** it stores one backup under `backups/`

#### Scenario: Once a day
- **WHEN** the newest backup is 23 hours old at an hourly check
- **THEN** no backup is taken, and the first check after it is more than a day old takes one

#### Scenario: Seven are kept, and the home server's are left alone
- **WHEN** an eighth backup is stored in a bucket that also holds the home server's backups
- **THEN** the oldest of the server's own is removed, 7 remain, and the home server's are all still there

#### Scenario: Without the key
- **WHEN** someone with only the bucket reads a backup object
- **THEN** it contains no readable usernames, file metadata, token hashes or server secret

#### Scenario: No key set
- **WHEN** the deployment has no backup key
- **THEN** its hourly checks store nothing, and `klenba admin backup` fails saying the backup key is not set

#### Scenario: On demand
- **WHEN** the owner runs `klenba admin backup`
- **THEN** a new backup is stored, and its name is printed

#### Scenario: The home server does not take them for its own
- **WHEN** `klenba-server admin restore-backup` lists the backups in a bucket that also holds the Worker's
- **THEN** only the home server's backups are listed

#### Scenario: A namespace too big to copy at once
- **WHEN** a namespace holds more revisions than one step copies, and a backup larger than one part of the bucket's uploads is taken
- **THEN** the backup is stored, and a restore of it into an empty server reports the same sequence value, usage and counts as the namespace had

#### Scenario: Committed during the backup
- **WHEN** a device commits a change to a namespace while the namespace is being copied
- **THEN** the commit succeeds, and the backup holds the namespace as it was when its copy began, without that change

#### Scenario: Leftover uploads
- **WHEN** a namespace holds a chunk that was uploaded but never committed, and a backup is taken
- **THEN** the backup holds no record of that chunk

#### Scenario: A piece removed
- **WHEN** a part of a backup is removed, repeated, moved, or cut off at the end, and the backup is checked or restored
- **THEN** it is refused as altered, and the server is unchanged

### Requirement: Restoring on Cloudflare
`klenba admin restore-backup` SHALL list the server's own backups, newest first, with when each was taken and its size. Every restore command SHALL go to the signed-in account's server, or to the server named with `--server`, and SHALL need the admin token, as the other admin commands do.

`klenba admin restore-backup <name> --check` SHALL open that backup on the server with its backup key, and check that the whole backup is there and unaltered. It SHALL say when the backup was taken and what it holds, and change nothing.

`klenba admin restore-backup <name>` SHALL restore that backup only into a server whose accounts and every namespace in the backup are empty, and refuse otherwise, changing nothing. A namespace part way through a restore that stopped SHALL count as empty. A namespace that, once its pages are loaded, does not hold exactly what the backup does SHALL be left unfinished, and the restore refused, saying so. A backup that cannot be opened with the server's backup key, or was altered or renamed, SHALL be refused, changing nothing. Backups in the format before this change SHALL still be restored.

A restore SHALL succeed whatever the size of the backup, within the limits of the bucket. If it stops part way, running it again SHALL finish it, and the result SHALL be the same as that of a restore that never stopped. The accounts SHALL be restored last, so that until a restore finishes, no device can use the server.

After a restore, the server SHALL answer every API request as it did when the backup was taken: the same devices are signed in, the same feeds and sequence values are returned, and every chunk committed before the backup is found in the bucket. The command SHALL then compare, for each namespace, the sequence value, usage and counts the server reports with those in the backup, and say whether they agree. Last, it SHALL say when the backup was taken, and that every computer that synced since then must sign out and in again.

#### Scenario: A fresh deployment
- **WHEN** a Worker is deleted, deployed again with the same bucket, admin token and backup key, and its newest backup is restored
- **THEN** a device signed in before the backup still works, its changes feed is as it was at the backup, and every file committed before the backup downloads byte for byte

#### Scenario: Checking first
- **WHEN** the owner runs `restore-backup <name> --check`
- **THEN** it says when the backup was taken and what it holds, and the server is unchanged

#### Scenario: Not over existing data
- **WHEN** a backup is restored into a server that already has a user
- **THEN** it is refused, and the server is unchanged

#### Scenario: The wrong key
- **WHEN** a backup is restored, or checked, on a server whose backup key is not the one it was sealed with
- **THEN** it is refused, saying the backup cannot be read with this key, and the server is unchanged

#### Scenario: Computers are told to start afresh
- **WHEN** a backup is restored
- **THEN** the command prints when the backup was taken, and says every computer that synced since then must sign out and in again

#### Scenario: Stopped part way
- **WHEN** a restore stops after some namespaces' pages are loaded but before it finishes, and is run again
- **THEN** it finishes, and the server reports the same sequence values, usage and counts as the backup

#### Scenario: Nobody signs in to a half-restored server
- **WHEN** a restore has stopped part way
- **THEN** no device token from the backup is accepted, until the restore is run again and finishes

#### Scenario: An older backup
- **WHEN** a backup taken before this change is restored into an empty server
- **THEN** it is restored as before

### Requirement: Stopping
`klenba-server serve` SHALL stop when it receives SIGTERM, as when it receives Ctrl-C (SIGINT). It SHALL stop taking new requests, answer each `wait` in flight at once with nothing changed, as if its timeout had passed, let the other requests in flight finish, and exit with success. Nothing a request committed before the stop SHALL be lost.

#### Scenario: Docker stops it
- **WHEN** `docker stop` sends the server SIGTERM
- **THEN** the server exits with success well within Docker's 10-second grace, without being killed

#### Scenario: A client is waiting
- **WHEN** the server is asked to stop while a client's `wait` has 60 seconds left to run
- **THEN** that `wait` answers at once with no namespaces changed, and the server exits

### Requirement: Request bodies
Both servers SHALL refuse a request body over its route's limit with 413, without ever holding more of it than the limit. The limit is 16 MiB for a JSON body; an upload's is in `chunk-storage`'s "Chunk upload". A body whose declared length is over the limit SHALL be refused by that length alone. A body without a declared length SHALL be read only until it passes the limit. A refused body SHALL NOT prevent the client's next request on the same connection from being answered.

#### Scenario: A declared length over the limit
- **WHEN** an anonymous client sends `POST /v1/login` declaring a 64 MiB body
- **THEN** the server answers 413, and requests beside it are answered as usual

#### Scenario: No declared length
- **WHEN** a client sends a JSON body over 16 MiB without a declared length
- **THEN** the server answers 413, having read no more than the limit and a little over

### Requirement: Health check command
`klenba-server health`, run with the server's settings on the machine where it runs, SHALL ask that server's `/v1/health`, asking on the loopback address when the server listens on every interface. It SHALL exit 0 when the server answers that it is healthy, and 1 with the reason when it does not or does not answer within 5 seconds.

#### Scenario: Running
- **WHEN** `klenba-server health` runs beside a server that is serving
- **THEN** it exits 0

#### Scenario: Stopped
- **WHEN** `klenba-server health` runs with no server listening
- **THEN** it prints why it is not healthy and exits 1

### Requirement: No credentials in errors or logs
The home server SHALL NOT put a presigned URL, nor any part of its signature or credential, into an error or a log line.

#### Scenario: A bucket that cannot be reached
- **WHEN** an upload to the chunk bucket fails because nothing answers
- **THEN** the error says the connection failed, and holds no URL, signature or credential

### Requirement: Backups taken at once
A backup taken by `klenba-server admin backup` while the server takes its own SHALL succeed beside it: each copy SHALL have a file of its own, and only copies left by an interrupted backup more than a day old SHALL be removed.

#### Scenario: Two backups at once
- **WHEN** the server's hourly backup and an owner's `admin backup` copy the database at the same moment
- **THEN** both copies complete

### Requirement: Test routes on Cloudflare
A Worker built with its test routes SHALL answer them only for requests carrying its admin token in an `X-Klenba-Test-Token` header, and SHALL answer 404 to any other request for them. A Worker without its admin token set SHALL answer every test route 404.

#### Scenario: A stranger
- **WHEN** someone requests a test route of the throwaway test deployment without the header
- **THEN** the Worker answers 404 and runs nothing

### Requirement: Schema versions on Cloudflare
Each Durable Object SHALL record the version of each schema it holds, and when it starts SHALL run, in order, each migration after the recorded one. One recorded at a newer version than the Worker knows SHALL be refused, and the object SHALL then answer every call 503 `unavailable`.

#### Scenario: Started again
- **WHEN** an object whose schema is up to date starts again
- **THEN** no migration runs

#### Scenario: An older Worker
- **WHEN** an object's schema is recorded newer than the deployed Worker's migrations
- **THEN** the object answers 503 rather than using the data

### Requirement: Version on Cloudflare
A server on Cloudflare SHALL answer `GET /v1/health` with `{"status": "ok", "version": "<commit>"}`, where `<commit>` is the git commit it was built from, abbreviated, with `-dirty` appended when it was built from a tree with uncommitted changes to tracked files, or `unknown` when it was built without git. The health check SHALL stay public.

#### Scenario: What is deployed
- **WHEN** the Worker built from commit `8c57aad` with no uncommitted changes is deployed and someone runs `curl https://api.klenba.app/v1/health`
- **THEN** the answer is 200 `{"status": "ok", "version": "8c57aad"}`

#### Scenario: Deployed with uncommitted changes
- **WHEN** the Worker is deployed from a tree at commit `8c57aad` with an uncommitted change to a tracked file
- **THEN** its health answer's `version` is `8c57aad-dirty`

### Requirement: Observing on Cloudflare
A server on Cloudflare SHALL be deployed with Cloudflare's logs and traces on, so that for every request the owner can see its log lines, its outcome, and the time it spent in its calls to Durable Objects and to the bucket. These SHALL be kept in the owner's Cloudflare account. The production Worker SHALL also export its logs, and its traces when the destination accepts them, to the owner's PostHog project over OpenTelemetry, and to no other service. What reaches PostHog SHALL NOT contain a token, a password, an invite code, or anything from a request body. The test deployment SHALL be deployed with logs and traces on, and SHALL export nothing.

#### Scenario: A deployed request
- **WHEN** a client syncs with a server deployed from `wrangler.toml`
- **THEN** each of its requests can be found in the Cloudflare dashboard, with its log lines and a trace of its calls to Durable Objects and to the bucket

#### Scenario: Charted in PostHog
- **WHEN** the production Worker has served requests for an hour
- **THEN** its request lines are in the owner's PostHog project, with `route`, `status` and `ms`, so that requests, latency and errors per route can be charted over time

#### Scenario: Nowhere else
- **WHEN** `wrangler.toml` is read
- **THEN** its only destinations outside Cloudflare are the owner's PostHog ones, and the test deployment names none

#### Scenario: An invite code stays out
- **WHEN** someone looks up an invite code, as the server issues them, on the production Worker
- **THEN** the code appears nowhere in what PostHog received for that request, its place in the address showing `REDACTED`

### Requirement: Request log on Cloudflare
A server on Cloudflare SHALL log one line for every request to its API, its admin routes included, as a JSON object holding:
- `route`: a fixed name for the route, the same for every request to it, or `not_found` for a path that is no route;
- `method`: the request's HTTP method;
- `status`: the HTTP status it answered;
- `ms`: the time from receiving the request to having its answer, in whole milliseconds.

Requests refused before they are routed, such as those whose body is too large, SHALL be logged too, under the route their method and path name. The line SHALL NOT contain the request's path or query, the client's address, any token or token hash, a username, an invite code, or a namespace, chunk or device ID.

#### Scenario: A commit
- **WHEN** a client commits to a namespace and the server answers 200
- **THEN** one line is logged with `route` `commit`, `method` `POST`, `status` 200 and the duration, and nothing that names the namespace

#### Scenario: An invite looked up
- **WHEN** a client looks up an invite code
- **THEN** the line logged has `route` `invite`, and does not contain the code

#### Scenario: Refused before routing
- **WHEN** a request to sign in sends a body over the limit
- **THEN** one line is logged with `route` `login` and `status` 413

#### Scenario: No such route
- **WHEN** a client requests a path that is no route
- **THEN** one line is logged with `route` `not_found` and `status` 404
