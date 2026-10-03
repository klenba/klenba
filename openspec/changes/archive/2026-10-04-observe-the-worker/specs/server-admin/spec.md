# Spec Delta

## ADDED Requirements

### Requirement: Observing on Cloudflare
A server on Cloudflare SHALL be deployed with Cloudflare's logs and traces on, so that for every request the owner can see its log lines, its outcome, and the time it spent in its calls to Durable Objects and to the bucket. These SHALL be kept in the owner's Cloudflare account and sent to no other service. The test deployment SHALL be deployed the same way.

#### Scenario: A deployed request
- **WHEN** a client syncs with a server deployed from `wrangler.toml`
- **THEN** each of its requests can be found in the Cloudflare dashboard, with its log lines and a trace of its calls to Durable Objects and to the bucket

#### Scenario: Nowhere else
- **WHEN** `wrangler.toml` is read
- **THEN** it names no destination for logs or traces outside Cloudflare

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
