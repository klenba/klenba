# content-chunking Specification

## Purpose
Defines how file contents are split into chunks and how each chunk is given an opaque, deterministic ID, so that clients can deduplicate and resume transfers within a namespace while the server cannot recognise or fingerprint known files.

## Requirements

### Requirement: Content-defined chunk boundaries
File contents SHALL be split with content-defined chunking into chunks of at least 512 KiB and at most 8 MiB, targeting an average of 2 MiB. Only the final chunk of a file MAY be smaller than 512 KiB. Concatenating a file's chunks in order SHALL reproduce the file exactly.

#### Scenario: Size bounds
- **WHEN** a file larger than 8 MiB is chunked
- **THEN** every chunk is at most 8 MiB and every chunk except the last is at least 512 KiB

#### Scenario: Lossless
- **WHEN** a file is chunked and the chunks are concatenated in order
- **THEN** the result is byte-identical to the file

#### Scenario: Small file
- **WHEN** a file smaller than 512 KiB is chunked
- **THEN** it produces exactly one chunk equal to the whole file

#### Scenario: Empty file
- **WHEN** an empty file is chunked
- **THEN** it produces zero chunks

### Requirement: Keyed, deterministic boundaries
Chunk boundaries SHALL be determined by the file contents and the namespace dedup key. The same contents and key SHALL always produce the same boundaries.

#### Scenario: Deterministic across devices
- **WHEN** two devices chunk the same file with the same namespace key
- **THEN** they produce the same chunk boundaries

#### Scenario: Boundaries depend on the key
- **WHEN** the same 64 MiB random file is chunked under two different namespace keys
- **THEN** the sequences of chunk sizes differ

### Requirement: Edit locality
An edit to part of a file SHALL change only the chunks near the edit, not every chunk after it.

#### Scenario: Insertion in a large file
- **WHEN** one byte is inserted near the start of a 64 MiB random file and it is chunked again
- **THEN** at least 75% of the original chunk IDs are still present in the new chunk list

### Requirement: Chunk IDs
A chunk's ID SHALL be the 32-byte keyed BLAKE3 hash of the chunk's plaintext under the namespace dedup key.

#### Scenario: Deduplication within a namespace
- **WHEN** identical chunk contents are hashed in the same namespace
- **THEN** they have the same chunk ID

#### Scenario: No cross-namespace linkage
- **WHEN** identical chunk contents are hashed in two different namespaces
- **THEN** their chunk IDs differ

#### Scenario: Not an unkeyed hash
- **WHEN** a chunk ID is compared to the unkeyed BLAKE3 or SHA-256 hash of the same plaintext
- **THEN** they differ

### Requirement: Chunk verification on read
After decrypting a chunk, the reader SHALL recompute its chunk ID from the plaintext and SHALL reject the chunk if it does not match the requested ID.

#### Scenario: Mismatched chunk
- **WHEN** a chunk decrypts successfully but its recomputed ID differs from the requested ID
- **THEN** the chunk is rejected with an integrity error

### Requirement: Bounded memory
Chunking SHALL process input incrementally, holding at most one maximum-size chunk plus a fixed buffer in memory, regardless of file size.

#### Scenario: Very large file
- **WHEN** a file much larger than available memory is chunked
- **THEN** chunking completes and memory use stays bounded by the maximum chunk size plus a constant
