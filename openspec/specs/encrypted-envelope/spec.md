# encrypted-envelope Specification

## Purpose
Defines the single versioned ciphertext format used for every encrypted object in klenba (chunks, entry metadata and wrapped keys), including how each ciphertext is bound to its purpose and identity so an untrusted server cannot substitute one for another.

## Requirements

### Requirement: Envelope layout
Every ciphertext SHALL be encoded as: 1 byte format version, 1 byte algorithm, 16 bytes `key_id`, 24 bytes nonce, then the ciphertext followed by a 16-byte authentication tag. Format version 1 is `0x01`. Algorithm `0x01` is XChaCha20-Poly1305. The envelope overhead SHALL be exactly 58 bytes.

#### Scenario: Envelope size
- **WHEN** a plaintext of n bytes is encrypted
- **THEN** the envelope is exactly n + 58 bytes long

#### Scenario: Key is identified
- **WHEN** an envelope is parsed
- **THEN** its `key_id` identifies the key it was encrypted with, without decrypting

### Requirement: Random nonces
Each encryption SHALL use a fresh 24-byte nonce from a cryptographically secure random source.

#### Scenario: Same plaintext, different ciphertext
- **WHEN** the same plaintext is encrypted twice with the same key and context
- **THEN** the two envelopes differ

### Requirement: Context binding
Encryption and decryption SHALL take a context consisting of a purpose and an object identity. The associated data SHALL be the envelope header (version, algorithm, `key_id`) followed by the purpose label and the identity. The defined contexts are:
- chunk: label `klenba/chunk/v1`, identity the 32-byte chunk ID
- metadata: label `klenba/meta/v1`, identity namespace ID, entry ID and revision
- wrapped key: label `klenba/wrap/v1`, identity wrapped-key kind, owner ID and the wrapped key's `key_id`

#### Scenario: Correct context decrypts
- **WHEN** an envelope is decrypted with the same key and context used to encrypt it
- **THEN** the original plaintext is returned

#### Scenario: Swapped chunk is detected
- **WHEN** a chunk envelope encrypted for chunk ID A is decrypted as chunk ID B
- **THEN** decryption fails

#### Scenario: Swapped metadata is detected
- **WHEN** a metadata envelope for entry E revision 6 is decrypted as entry E revision 7, or as another entry
- **THEN** decryption fails

#### Scenario: Purpose cannot be confused
- **WHEN** a chunk envelope is decrypted in a metadata context with otherwise matching bytes
- **THEN** decryption fails

### Requirement: Integrity failures
Decryption SHALL fail, returning no plaintext, if the key is wrong, if the envelope `key_id` does not match the key supplied, or if any byte of the header, nonce, ciphertext or tag has been altered.

#### Scenario: Tampered byte
- **WHEN** any single byte of an envelope is changed
- **THEN** decryption fails: with an unsupported version or algorithm error for the first two bytes, a key mismatch error for the `key_id` bytes, and an integrity error for the nonce, ciphertext or tag

#### Scenario: Wrong key
- **WHEN** an envelope is decrypted with a different key
- **THEN** decryption fails and no partial plaintext is returned

#### Scenario: Key ID mismatch
- **WHEN** an envelope whose `key_id` differs from the supplied key's `key_id` is decrypted
- **THEN** decryption fails with a key mismatch error without attempting decryption

### Requirement: Unknown and malformed envelopes
Readers SHALL reject envelopes with an unknown format version or algorithm, and envelopes shorter than 58 bytes, with an error distinct from an integrity failure.

#### Scenario: Future version
- **WHEN** an envelope with version `0x02` is read by a version-1 reader
- **THEN** it is rejected as an unsupported version

#### Scenario: Truncated envelope
- **WHEN** an envelope of fewer than 58 bytes is read
- **THEN** it is rejected as malformed
