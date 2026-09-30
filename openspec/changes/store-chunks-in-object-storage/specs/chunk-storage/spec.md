# Spec Delta

## ADDED Requirements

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

## MODIFIED Requirements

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
