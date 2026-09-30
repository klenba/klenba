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
The server SHALL read its settings from a TOML file: the listen address, the data directory, the list of trusted proxy addresses, the chunk store (`disk`, the default, or `s3`) and, for `s3`, the endpoint, bucket, region (default `auto`) and access key ID. An environment variable `KLENBA_<SETTING>` SHALL override the corresponding file setting. The S3 secret key SHALL come only from `KLENBA_S3_SECRET_ACCESS_KEY` or from a file named by the `s3_secret_access_key_file` setting; a config file that contains the secret key itself SHALL be refused. With the `s3` store, a missing endpoint, bucket, access key ID or secret key, or an endpoint that is plain HTTP to anything but localhost, SHALL be an invalid setting. An invalid setting SHALL stop the server at startup with an error naming the setting.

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
The repository SHALL include a Dockerfile that builds the server into an image that runs as a non-root user, keeps all data under `/data`, and listens on port 8080 on all interfaces inside the container.

#### Scenario: Run in a container
- **WHEN** the image is run with a volume mounted at `/data` and `init` has been run in it
- **THEN** the server serves the API on port 8080 and writes nothing outside `/data`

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
