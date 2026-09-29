# chunk-storage Specification

## Purpose
Defines how encrypted chunks get to the server and back: which chunks a client still needs to upload, how uploads are stored write-once and durably, how quotas apply, and how chunks that were uploaded but never committed are cleaned up without ever losing committed data.

## Requirements

### Requirement: Missing-chunk check
`POST /v1/namespaces/{ns}/chunks/missing` SHALL take a list of chunk IDs and return those not stored in that namespace. A chunk stored in a different namespace SHALL count as missing.

#### Scenario: Resume after an interruption
- **WHEN** a client uploaded 7 of a file's 10 chunks before losing its connection, then asks which of the 10 are missing
- **THEN** the server returns the other 3

#### Scenario: No cross-namespace deduplication
- **WHEN** a chunk ID is stored in one namespace and checked in another
- **THEN** it is reported missing in the other

### Requirement: Chunk upload
`PUT /v1/namespaces/{ns}/chunks/{id}` SHALL store the request body as the chunk's envelope. The body SHALL be at most 8 MiB + 58 bytes (413 otherwise) and SHALL begin with a valid version 1 envelope header of at least the envelope minimum length (400 otherwise). A chunk SHALL count as stored only once its bytes are durably written.

#### Scenario: Upload and confirm
- **WHEN** a client uploads a chunk and then checks for missing chunks
- **THEN** the uploaded chunk is not reported missing

#### Scenario: Oversized body
- **WHEN** a client uploads a body larger than 8 MiB + 58 bytes
- **THEN** the server returns 413 and stores nothing

#### Scenario: Not an envelope
- **WHEN** a client uploads bytes whose header is not a version 1 envelope header
- **THEN** the server returns 400 and stores nothing

#### Scenario: Interrupted upload
- **WHEN** an upload is cut off before its body is complete
- **THEN** the chunk is still reported missing

### Requirement: Write-once chunks
Once a chunk ID is stored in a namespace, its bytes SHALL never change. A later upload of the same ID SHALL succeed without altering the stored bytes.

#### Scenario: Re-upload with different bytes
- **WHEN** a chunk ID that is already stored is uploaded again with different bytes
- **THEN** the request succeeds and a download still returns the original bytes

### Requirement: Chunk download
`GET /v1/namespaces/{ns}/chunks/{id}` SHALL return the stored envelope exactly as uploaded, and 404 for a chunk not stored in that namespace.

#### Scenario: Byte-for-byte
- **WHEN** a client downloads a chunk it uploaded
- **THEN** the bytes are identical to the upload

### Requirement: Quotas
A user's usage SHALL be the total size of the chunk envelopes stored in the namespaces they own. When a user has a quota, an upload that would take usage above it SHALL be rejected with 507 and nothing stored. A user without a quota SHALL have no limit. Re-uploading an already stored chunk SHALL NOT count again.

#### Scenario: Over quota
- **WHEN** a user with a 100 MiB quota and 99 MiB used uploads a 2 MiB chunk
- **THEN** the server returns 507 and usage stays at 99 MiB

#### Scenario: Usage is reported
- **WHEN** a user uploads three chunks of known sizes
- **THEN** their account's usage equals the sum of those sizes

### Requirement: Cleanup of uncommitted chunks
A chunk that no committed revision references, and that was stored more than 24 hours ago, SHALL be removed, and its size SHALL be subtracted from usage. A chunk referenced by any committed revision SHALL never be removed. Cleanup SHALL NOT remove a chunk that a commit in progress is about to reference.

#### Scenario: Abandoned upload
- **WHEN** a chunk is uploaded but never committed, and more than 24 hours pass
- **THEN** it is removed and reported missing again

#### Scenario: Committed chunk
- **WHEN** a chunk has been referenced by a committed revision, even one later superseded or deleted
- **THEN** it is never removed

#### Scenario: Commit races cleanup
- **WHEN** cleanup runs at the same moment as a commit that references an old uncommitted chunk
- **THEN** either the commit succeeds and the chunk is kept, or the chunk is removed first and the commit fails with `missing_chunks`; a committed revision never references a removed chunk
