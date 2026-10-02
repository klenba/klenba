## MODIFIED Requirements

### Requirement: Missing-chunk check
`POST /v1/namespaces/{ns}/chunks/missing` SHALL take a list of at most 10 000 chunk IDs and return those not stored in that namespace, each once, in the order first asked for. A longer list SHALL be refused with 400. A chunk stored in a different namespace SHALL count as missing.

#### Scenario: Resume after an interruption
- **WHEN** a client uploaded 7 of a file's 10 chunks before losing its connection, then asks which of the 10 are missing
- **THEN** the server returns the other 3

#### Scenario: Duplicates
- **WHEN** a client asks about a list that names one missing chunk twice, with others between
- **THEN** that chunk is returned once

#### Scenario: Too many IDs
- **WHEN** a client asks about 10 001 IDs
- **THEN** the server answers 400

#### Scenario: No cross-namespace deduplication
- **WHEN** a chunk ID is stored in one namespace and checked in another
- **THEN** it is reported missing in the other

### Requirement: Quotas
A user's usage SHALL be the total size of the chunk envelopes stored in the namespaces they own. When a user has a quota, an upload that would take usage above it SHALL be rejected with 507 and nothing stored, judged by its length before its bytes are written anywhere. A user without a quota SHALL have no limit. Re-uploading an already stored chunk SHALL NOT count again.

#### Scenario: Over quota
- **WHEN** a user with a 100 MiB quota and 99 MiB used uploads a 2 MiB chunk
- **THEN** the server returns 507 and usage stays at 99 MiB

#### Scenario: Refused before it is stored
- **WHEN** an upload over quota is sent to a server whose chunk store cannot be reached
- **THEN** the server still answers 507, having never tried to store it

#### Scenario: Usage is reported
- **WHEN** a user uploads three chunks of known sizes
- **THEN** their account's usage equals the sum of those sizes
