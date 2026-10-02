## MODIFIED Requirements

### Requirement: Container image
The repository SHALL include a Dockerfile that builds the server into an image that runs as a non-root user, keeps all data under `/data`, and listens on port 8080 on all interfaces inside the container. The image SHALL check its own health with `klenba-server health` every 30 seconds.

#### Scenario: Run in a container
- **WHEN** the image is run with a volume mounted at `/data` and `init` has been run in it
- **THEN** the server serves the API on port 8080 and writes nothing outside `/data`

#### Scenario: Healthy
- **WHEN** the container has run for a minute with its database reachable
- **THEN** `docker ps` shows it as healthy

## ADDED Requirements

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
