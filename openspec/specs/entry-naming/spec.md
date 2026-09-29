# entry-naming Specification

## Purpose
Defines how file and folder names are validated, normalized and turned into opaque name tags, and how an entry's descriptive metadata is encoded and encrypted, so that the server can enforce one name per folder without learning any names and every client platform can represent every synced name.

## Requirements

### Requirement: Entry identifiers
Every entry SHALL have a random 128-bit entry ID that does not change when the entry is renamed or moved. The root folder of a namespace SHALL use the all-zero entry ID.

#### Scenario: Rename keeps identity
- **WHEN** an entry is renamed or moved
- **THEN** its entry ID is unchanged

### Requirement: Name validation
A name SHALL be rejected if it is empty, is `.` or `..`, exceeds 255 bytes in UTF-8, contains `/`, `\`, NUL, any control character, or any of `< > : " | ? *`, ends with a space or a dot, or is a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`), compared case-insensitively, with or without an extension. Rejection SHALL report which rule was violated.

#### Scenario: Ordinary names are accepted
- **WHEN** names such as `report final.pdf`, `.bashrc`, `日本語.txt` or `café` are validated
- **THEN** they are accepted

#### Scenario: Forbidden characters
- **WHEN** a name such as `notes:v2.txt` or `a?b` is validated
- **THEN** it is rejected, identifying the forbidden character rule

#### Scenario: Reserved device names
- **WHEN** a name such as `CON`, `nul.txt` or `Com1.log` is validated
- **THEN** it is rejected as a reserved name

#### Scenario: Trailing dot or space
- **WHEN** a name such as `draft.` or `draft ` is validated
- **THEN** it is rejected

#### Scenario: Too long
- **WHEN** a name of 256 UTF-8 bytes is validated
- **THEN** it is rejected as too long

### Requirement: Name normalization
For comparison and name tags, a name SHALL be normalized to Unicode NFC and then case-folded with Unicode default full case folding. The original, un-normalized name SHALL be preserved in the entry metadata.

#### Scenario: Composed and decomposed forms match
- **WHEN** `café` written with a precomposed `é` and `café` written as `e` plus a combining accent are normalized
- **THEN** the normalized forms are identical

#### Scenario: Case variants match
- **WHEN** `README.md` and `readme.md` are normalized
- **THEN** the normalized forms are identical

#### Scenario: Original spelling kept
- **WHEN** an entry named `README.md` is stored and its metadata later decrypted
- **THEN** the name is `README.md`, not the normalized form

### Requirement: Name tags
Each entry SHALL have a 32-byte name tag equal to the keyed BLAKE3 hash, under the namespace name-tag key, of the parent's 16-byte entry ID followed by the normalized name encoded as UTF-8. The name tag SHALL reveal nothing about the name other than equality with other tags in the same folder of the same namespace.

#### Scenario: Collision in the same folder
- **WHEN** two devices create `Notes.txt` and `notes.txt` in the same folder
- **THEN** the two entries have the same name tag

#### Scenario: Same name in different folders
- **WHEN** entries with the same name exist under two different parents
- **THEN** their name tags differ

#### Scenario: Same name in different namespaces
- **WHEN** entries with the same name and the same parent ID exist in two different namespaces
- **THEN** their name tags differ

### Requirement: Entry metadata
Each entry revision SHALL carry metadata with the fields `name` (original name), `kind` (`file` or `dir`), `size` (bytes), `mtime_ns` (modification time in nanoseconds since the Unix epoch) and `executable` (boolean), encoded as deterministic CBOR (RFC 8949). Directories SHALL have `size` 0 and `executable` false. Readers SHALL ignore unknown fields and SHALL reject metadata missing a required field.

#### Scenario: Deterministic encoding
- **WHEN** the same metadata is encoded twice
- **THEN** the encoded bytes are identical

#### Scenario: Forward compatibility
- **WHEN** metadata containing an additional unknown field is decoded
- **THEN** decoding succeeds and the known fields are returned

#### Scenario: Missing field
- **WHEN** metadata without a `name` field is decoded
- **THEN** decoding fails with a malformed metadata error

### Requirement: Metadata encryption
Entry metadata SHALL be encrypted with the namespace metadata key in the metadata envelope context bound to the namespace ID, entry ID and revision.

#### Scenario: Round trip
- **WHEN** metadata is encrypted for an entry revision and decrypted with the same namespace key, entry ID and revision
- **THEN** the original metadata is returned

#### Scenario: Server cannot read names
- **WHEN** the encrypted metadata is inspected without the namespace key
- **THEN** none of the name, size, modification time or executable flag can be recovered

### Requirement: Entry kind visible to the server
Every entry and every revision SHALL carry its kind (`file` or `dir`) in plaintext alongside its encrypted metadata, so the server can enforce tree rules. A client SHALL reject an entry whose plaintext kind differs from the kind in its decrypted metadata, treating it as an integrity failure.

#### Scenario: Consistent kind
- **WHEN** a client decrypts the metadata of an entry whose plaintext kind is `dir` and the metadata kind is `dir`
- **THEN** the entry is accepted

#### Scenario: Mismatched kind
- **WHEN** an entry's plaintext kind is `file` but its decrypted metadata says `dir`
- **THEN** the client rejects the entry with an integrity error
