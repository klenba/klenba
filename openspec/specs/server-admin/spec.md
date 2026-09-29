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
The server SHALL read its settings from a TOML file: the listen address, the data directory and the list of trusted proxy addresses. An environment variable `KLENBA_<SETTING>` SHALL override the corresponding file setting. An invalid setting SHALL stop the server at startup with an error naming the setting.

#### Scenario: Environment override
- **WHEN** the file sets the listen address and `KLENBA_LISTEN` sets a different one
- **THEN** the server listens on the address from `KLENBA_LISTEN`

#### Scenario: Invalid setting
- **WHEN** the listen address is not a valid socket address
- **THEN** the server exits at startup with an error naming the listen address setting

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
