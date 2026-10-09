## MODIFIED Requirements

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
