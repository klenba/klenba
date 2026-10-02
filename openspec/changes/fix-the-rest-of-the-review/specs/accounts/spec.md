## MODIFIED Requirements

### Requirement: Login throttling
After 10 failed authentication attempts (login, recover, or a wrong current password auth key) within 15 minutes from one client IP, the server SHALL answer further attempts from that IP with 429 and a `Retry-After` header until the window has passed, even when the attempt would have succeeded. After 10 failed attempts within 15 minutes for one username, from any IP, the server SHALL answer a further attempt for that username with 429 and a `Retry-After` header instead of 401 when its key is wrong, until the window has passed; an attempt with the right key SHALL succeed, so that failures from elsewhere never lock out the account's owner. The server SHALL keep the failed attempts with the accounts, so that restarting it does not reset the count. A username that no account could have, one that is not 1 to 64 of `a-z`, `0-9`, `.`, `-` and `_`, SHALL be answered as an unknown username is. Its failure SHALL count against the client IP only, and nothing SHALL be stored under the username. On a home server, the client IP SHALL be taken from `X-Forwarded-For` only when the request comes from a configured trusted proxy, reading repeated headers as one list in order. On Cloudflare, the client IP SHALL be the one Cloudflare reports for the request, and headers the client sets SHALL have no effect.

#### Scenario: Guessing passwords
- **WHEN** 10 wrong logins are made from one IP within 15 minutes
- **THEN** the 11th attempt from that IP gets 429 even with the correct auth key

#### Scenario: Guessing one username from many addresses
- **WHEN** 10 wrong logins for one username are made within 15 minutes, each from a different IP
- **THEN** a login with the correct auth key from another IP succeeds, and one with a wrong key gets 429

#### Scenario: A restart does not reset the count
- **WHEN** 10 wrong logins are made from one IP, and the server restarts before 15 minutes have passed
- **THEN** the next attempt from that IP gets 429 even with the correct auth key

#### Scenario: Forged forwarding header
- **WHEN** a client that is not a trusted proxy sends `X-Forwarded-For` with varying addresses
- **THEN** throttling uses the connection's own address and the header has no effect

#### Scenario: A proxy that adds its own header
- **WHEN** a trusted proxy sends the client's forged `X-Forwarded-For` followed by a second `X-Forwarded-For` header with the address it saw
- **THEN** throttling uses the address the proxy saw

#### Scenario: On Cloudflare
- **WHEN** a client of the server on Cloudflare sends `X-Forwarded-For` with varying addresses
- **THEN** throttling uses the address Cloudflare reports, and the header has no effect

#### Scenario: A username no account could have
- **WHEN** a login, recover or recovery-bundle request names a 1 MiB username
- **THEN** it is answered as an unknown username is, nothing is stored under that name, and the failure counts against the client's address

## ADDED Requirements

### Requirement: Key bundle updates move forward
A password change, recovery-key replacement or recovery SHALL be refused with 409 `bundle_conflict` unless the new key bundle's generation is higher than the stored one's.

#### Scenario: A stale generation
- **WHEN** a password change sends a bundle whose generation equals the stored bundle's
- **THEN** the server answers 409 and keeps the stored bundle

### Requirement: An unavailable database
A server that cannot use its database SHALL answer requests with 503 `unavailable`, and SHALL NOT answer as if the data were empty.

#### Scenario: A schema that cannot be brought up to date
- **WHEN** a namespace's storage on Cloudflare cannot be brought to the schema version the Worker needs
- **THEN** every request for that namespace gets 503 `unavailable`
