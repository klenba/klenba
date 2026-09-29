# Spec Delta

## ADDED Requirements

### Requirement: Entry kind visible to the server
Every entry and every revision SHALL carry its kind (`file` or `dir`) in plaintext alongside its encrypted metadata, so the server can enforce tree rules. A client SHALL reject an entry whose plaintext kind differs from the kind in its decrypted metadata, treating it as an integrity failure.

#### Scenario: Consistent kind
- **WHEN** a client decrypts the metadata of an entry whose plaintext kind is `dir` and the metadata kind is `dir`
- **THEN** the entry is accepted

#### Scenario: Mismatched kind
- **WHEN** an entry's plaintext kind is `file` but its decrypted metadata says `dir`
- **THEN** the client rejects the entry with an integrity error
