# chunk-storage Specification

## Purpose
Defines how encrypted chunks get to the server and back: which chunks a client still needs to upload, how uploads are stored write-once and durably, how quotas apply, and how chunks that were uploaded but never committed are cleaned up without ever losing committed data.

## Requirements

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

### Requirement: Cleanup of uncommitted chunks
A chunk that no committed revision references, and that was stored more than 24 hours ago, SHALL be removed, and its size SHALL be subtracted from usage. A chunk referenced by any committed revision SHALL never be removed. Cleanup SHALL NOT remove a chunk that a commit in progress is about to reference. Bytes in the store that no chunk records (an upload interrupted after storing its bytes, or a removal that failed) SHALL be removed once they are more than 24 hours old; bytes a chunk records SHALL never be removed this way.

#### Scenario: Abandoned upload
- **WHEN** a chunk is uploaded but never committed, and more than 24 hours pass
- **THEN** it is removed and reported missing again

#### Scenario: Committed chunk
- **WHEN** a chunk has been referenced by a committed revision, even one later superseded or deleted
- **THEN** it is never removed

#### Scenario: Commit races cleanup
- **WHEN** cleanup runs at the same moment as a commit that references an old uncommitted chunk
- **THEN** either the commit succeeds and the chunk is kept, or the chunk is removed first and the commit fails with `missing_chunks`; a committed revision never references a removed chunk

#### Scenario: Interrupted after storing the bytes
- **WHEN** an upload stored its bytes, the server stopped before recording the chunk, and more than 24 hours pass
- **THEN** the bytes are removed from the store, and every recorded chunk's bytes are still there

### Requirement: Chunk store
The server SHALL keep chunk bytes in the configured store: its data directory, or an S3-compatible bucket. Clients SHALL see no difference between the two. A chunk's bytes SHALL be stored before the server takes any lock that commits wait on, so no commit waits on a transfer to the store. When two uploads of the same chunk race, the chunk SHALL be stored once, and the bytes of the upload that lost SHALL be removed.

#### Scenario: A bucket
- **WHEN** the server keeps chunks in a bucket, and a client uploads a chunk, checks for missing chunks and downloads it
- **THEN** the chunk is not reported missing, and the downloaded bytes are identical to the upload

#### Scenario: Two uploads of one chunk
- **WHEN** two devices upload the same chunk at the same moment
- **THEN** both uploads succeed, the chunk is stored once, and only one copy of its bytes remains in the store

#### Scenario: The bucket cannot be reached
- **WHEN** the bucket cannot be reached while a client uploads a chunk
- **THEN** the upload fails with a server error and nothing is recorded, while commits referencing chunks already stored still succeed
