# Spec Delta

## MODIFIED Requirements

### Requirement: Login throttling
After 10 failed authentication attempts (login, recover, or a wrong current password auth key) within 15 minutes for one username, or from one client IP, the server SHALL answer further attempts for that username or IP with 429 and a `Retry-After` header until the window has passed, even when the attempt would have succeeded. The server SHALL keep the failed attempts with the accounts, so that restarting it does not reset the count. A username that no account could have, one that is not 1 to 64 of `a-z`, `0-9`, `.`, `-` and `_`, SHALL be answered as an unknown username is. Its failure SHALL count against the client IP only, and nothing SHALL be stored under the username. On a home server, the client IP SHALL be taken from `X-Forwarded-For` only when the request comes from a configured trusted proxy. On Cloudflare, the client IP SHALL be the one Cloudflare reports for the request, and headers the client sets SHALL have no effect.

#### Scenario: Guessing passwords
- **WHEN** 10 wrong logins for one username are made within 15 minutes
- **THEN** the 11th attempt gets 429 even with the correct auth key

#### Scenario: A restart does not reset the count
- **WHEN** 10 wrong logins for one username are made, and the server restarts before 15 minutes have passed
- **THEN** the next attempt gets 429 even with the correct auth key

#### Scenario: Forged forwarding header
- **WHEN** a client that is not a trusted proxy sends `X-Forwarded-For` with varying addresses
- **THEN** throttling uses the connection's own address and the header has no effect

#### Scenario: On Cloudflare
- **WHEN** a client of the server on Cloudflare sends `X-Forwarded-For` with varying addresses
- **THEN** throttling uses the address Cloudflare reports, and the header has no effect

#### Scenario: A username no account could have
- **WHEN** a login, recover or recovery-bundle request names a 1 MiB username
- **THEN** it is answered as an unknown username is, nothing is stored under that name, and the failure counts against the client's address
