# Spec Delta

## ADDED Requirements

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
