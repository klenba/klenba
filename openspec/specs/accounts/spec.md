# accounts Specification

## Purpose
Lets people join a klenba server by invitation, sign in from any number of devices, change or recover their password, and revoke devices, while the server holds only hashes of the secrets that prove who they are and never anything that can decrypt their data.

## Requirements

### Requirement: Invite lookup
`GET /v1/invites/{code}` SHALL return the username, user ID and namespace ID reserved by a valid invite. Unknown, expired and already-used invite codes SHALL all return 404, without saying which case applies.

#### Scenario: Valid invite
- **WHEN** a client looks up an invite created less than 7 days ago and not yet used
- **THEN** the server returns its username, user ID and namespace ID

#### Scenario: Expired or used invite
- **WHEN** a client looks up an invite that has expired or has already been used
- **THEN** the server returns 404

### Requirement: Signup
`POST /v1/signup` SHALL create an account from a valid invite code, a key bundle, a password auth key, a recovery auth key and a device name. The server SHALL accept the bundle only if it decodes as a klenba key bundle, its user ID is the invite's user ID, it holds a key for the invite's namespace, and its Argon2id parameters meet the format minimum. On success the server SHALL create the user, their root namespace mounted at `/`, and a first device, SHALL mark the invite used, and SHALL return the device ID and device token.

#### Scenario: Successful signup
- **WHEN** a client signs up with a valid invite and a matching bundle
- **THEN** the account exists, the invite can no longer be used, and the returned device token authenticates requests

#### Scenario: Bundle does not match the invite
- **WHEN** the bundle's user ID differs from the invite's, or it has no key for the invite's namespace
- **THEN** the server returns 400 and creates nothing

#### Scenario: Weak parameters
- **WHEN** the bundle's Argon2id parameters are below the format minimum
- **THEN** the server returns 400 and creates nothing

#### Scenario: Invite reused
- **WHEN** a second signup uses an invite that has already been used
- **THEN** the server returns 404 and creates nothing

### Requirement: Secrets stored only as hashes
The server SHALL store auth keys and device tokens only as SHA-256 hashes, and SHALL compare them in constant time. It SHALL NOT store or log auth keys, device tokens or invite codes in any recoverable form.

#### Scenario: Database holds no usable secrets
- **WHEN** the server's database is inspected after signup and login
- **THEN** it contains no auth key, device token or invite code, only their hashes

### Requirement: Prelogin
`POST /v1/prelogin` SHALL return, for a username, the salt and Argon2id parameters from that user's key bundle. For a username with no account, it SHALL return a salt derived from the server secret and the username, and the default parameters, so the response for an unknown username is stable across requests and has the same form as for a real one.

#### Scenario: Known user
- **WHEN** a client sends prelogin for an existing username
- **THEN** it receives that user's stored salt and parameters

#### Scenario: Unknown user
- **WHEN** a client sends prelogin twice for a username with no account
- **THEN** both responses carry the same 16-byte salt and the default parameters, and neither indicates that the account does not exist

### Requirement: Login
`POST /v1/login` SHALL, given a username, a password auth key and a device name, return a new device ID, device token and the user's key bundle when the auth key matches. A wrong auth key and an unknown username SHALL produce the same 401 response. A disabled user SHALL receive 403 even with the correct auth key.

#### Scenario: Correct password
- **WHEN** a client logs in with the correct password auth key
- **THEN** it receives a new device token and the key bundle

#### Scenario: Wrong password or unknown user
- **WHEN** a client logs in with a wrong auth key, or for a username that does not exist
- **THEN** the server returns 401 with the same error in both cases

#### Scenario: Disabled user
- **WHEN** a disabled user logs in with the correct auth key
- **THEN** the server returns 403

### Requirement: Device authentication
Every endpoint other than health, invite lookup, signup, prelogin, login and recover SHALL require a device token sent as `Authorization: Bearer <token>`. A missing, unknown or revoked token SHALL get 401. A token of a disabled user SHALL get 403.

#### Scenario: No token
- **WHEN** a request to an authenticated endpoint has no token
- **THEN** the server returns 401

#### Scenario: Disabled user's device
- **WHEN** a user is disabled and one of their devices makes a request
- **THEN** the server returns 403

### Requirement: Devices
`GET /v1/devices` SHALL list the user's devices with their ID, name, creation time and last-seen time. `DELETE /v1/devices/{id}` SHALL revoke one of the user's own devices, including the one making the request, after which its token SHALL no longer authenticate. A user SHALL NOT be able to list or revoke another user's devices.

#### Scenario: Revoke a lost laptop
- **WHEN** a user revokes one of their devices from another device
- **THEN** requests with the revoked device's token return 401 and the user's other devices keep working

#### Scenario: Someone else's device
- **WHEN** a user tries to revoke a device that belongs to another user
- **THEN** the server returns 404 and the device keeps working

### Requirement: Account information
`GET /v1/account` SHALL return the user's key bundle, its bundle revision, their storage usage in bytes, their quota (or none), and their mounts. In v1 there SHALL be exactly one mount: the user's root namespace at `/`.

#### Scenario: New account
- **WHEN** a newly signed-up user fetches their account
- **THEN** they receive the bundle they uploaded, bundle revision 1, usage 0 and a single mount at `/`

### Requirement: Password change
`PUT /v1/account/password` SHALL require a device token, the current password's auth key, the new bundle, the new password auth key and the expected bundle revision. The server SHALL accept the new bundle only if it differs from the stored bundle in the password slot alone, and only if the expected bundle revision is the current one (409 otherwise). On success the new password auth key SHALL replace the old one and the bundle revision SHALL increase by one.

#### Scenario: Password changed
- **WHEN** a user changes their password with the correct current auth key
- **THEN** login works with the new password's auth key and fails with the old one

#### Scenario: Stolen device without the password
- **WHEN** a request presents a valid device token but a wrong current password auth key
- **THEN** the server returns 401 and nothing changes

#### Scenario: Bundle changed elsewhere
- **WHEN** the new bundle alters anything other than the password slot, or the expected bundle revision is out of date
- **THEN** the server rejects it (400 or 409 respectively) and nothing changes

### Requirement: Recovery key regeneration
`PUT /v1/account/recovery-key` SHALL require a device token, the current password's auth key, the new bundle, the new recovery auth key and the expected bundle revision. The server SHALL accept the new bundle only if it differs from the stored bundle in the recovery slot alone and the expected revision is current. On success the new recovery auth key SHALL replace the old one.

#### Scenario: Recovery key replaced
- **WHEN** a user regenerates their recovery key
- **THEN** recovery works with the new recovery auth key and fails with the old one

### Requirement: Recover
`POST /v1/recover` SHALL, given a username, the recovery auth key, a new bundle, a new password auth key and a device name, replace the password slot and password auth key and return a new device token, provided the recovery auth key matches and the new bundle differs from the stored one in the password slot alone. A wrong recovery auth key SHALL get 401. The user's existing devices SHALL keep working.

#### Scenario: Forgotten password
- **WHEN** a user recovers with the correct recovery auth key and a new password
- **THEN** login works with the new password and the user's other devices are still signed in

#### Scenario: Wrong recovery key
- **WHEN** a client recovers with an incorrect recovery auth key
- **THEN** the server returns 401 and nothing changes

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

### Requirement: Recovery bundle
`POST /v1/recover/bundle` SHALL, given a username and a recovery auth key, return the user's key bundle and bundle revision when the recovery auth key matches. A wrong recovery auth key and an unknown username SHALL produce the same 401 response. A failure SHALL count as a failed authentication attempt for throttling, and a disabled user SHALL receive 403 even with the correct key.

#### Scenario: Recovering on a new device
- **WHEN** a client sends the correct recovery auth key for a username
- **THEN** it receives that user's key bundle and bundle revision

#### Scenario: Wrong key or unknown user
- **WHEN** a client sends a wrong recovery auth key, or a username that does not exist
- **THEN** the server returns 401 with the same error in both cases and no bundle

#### Scenario: Guessing is throttled
- **WHEN** 10 wrong recovery auth keys for one username are sent within 15 minutes
- **THEN** the 11th request gets 429 even with the correct key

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
