# Proposal

## Why

klenba is a self-hosted, end-to-end encrypted file sync service (a Dropbox alternative) made of a server that stores everything and clients that each sync one local folder to it. The server must never be able to read file contents, names, or keys, so the client and server have to agree exactly on how data is keyed, chunked, encrypted and named before either of them can be built. This change defines that shared foundation first, because every later change (server, client sync, history) depends on it and the format is security-critical and expensive to change once data exists.

## What Changes

- Create the Rust Cargo workspace with three crates: `klenba-core`, `klenba-server`, `klenba-client`. Only `klenba-core` gains real functionality in this change; the other two are empty skeletons that depend on it.
- Define the **key hierarchy**: password stretched with Argon2id and split via HKDF into an auth key and a key-encryption key; a random user master key; per-namespace keys from which content, metadata, name-tag and dedup subkeys are derived; a per-user X25519 keypair (generated now, reserved for future sharing).
- Define the **mandatory recovery key**: a 24-word (256-bit) key that independently derives its own auth key and key-encryption key, so a user can prove identity and unwrap the master key without their password.
- Define the **encrypted envelope** used for every ciphertext (chunks, metadata, wrapped keys): versioned, carrying a `key_id`, using XChaCha20-Poly1305 with random nonces.
- Define **content chunking**: content-defined chunking seeded by a per-namespace key, with chunk IDs computed as a keyed hash of the plaintext so the server cannot confirm file contents. Deduplication is scoped to a namespace (which is one per user in v1).
- Define **entry naming**: encrypted entry metadata (name, mtime, executable bit, real size) and a name tag (keyed HMAC over parent ID and a normalized name, NFC + case-folded) that lets the server enforce "one name per folder" without learning names, plus name validation that is safe on Linux, macOS and Windows.
- Define the shared data types both sides exchange (entry, revision, chunk reference, wrapped key bundle). Sync API endpoints are **not** defined here; they belong to the server and client changes.
- Write a format specification document that describes the byte-level formats independently of the Rust code.

## Capabilities

### New Capabilities
- `key-hierarchy`: how user keys are derived, generated, wrapped and unwrapped from a password or a recovery key, including password change and recovery key regeneration.
- `encrypted-envelope`: the versioned ciphertext format (algorithm, nonce, `key_id`, associated data) used for all encrypted data.
- `content-chunking`: how file contents are split into chunks and how opaque chunk IDs are computed.
- `entry-naming`: filename normalization, cross-platform name validation, name tags, and the encrypted entry metadata format.

### Modified Capabilities
<!-- None: this is the first change in the project. -->

## Impact

- New Cargo workspace and `klenba-core` crate; `klenba-server` and `klenba-client` are placeholders.
- New dependencies on established crypto crates only (Argon2id, HKDF, XChaCha20-Poly1305, X25519, keyed BLAKE3, BIP39 wordlist); no custom primitives.
- The format becomes a compatibility contract: later changes to it need a new envelope/format version rather than an in-place edit.
- The crypto design should be reviewed by someone other than its author before real user data is stored with it.
