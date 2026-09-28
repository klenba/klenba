# Tasks

## 1. Workspace scaffolding

- [x] 1.1 Create the Cargo workspace with `crates/klenba-core`, `crates/klenba-server` and `crates/klenba-client` (server and client as skeletons depending on core, edition 2024), plus a Rust `.gitignore`, and set `[profile.dev.package."*"] opt-level = 3` so dependencies such as Argon2 and BLAKE3 run optimised in tests; verify `cargo build --workspace` succeeds
- [x] 1.2 Pin the toolchain with `rust-toolchain.toml` and configure `rustfmt` and `clippy` (deny warnings in CI mode); verify `cargo fmt --check` and `cargo clippy --workspace -- -D warnings` pass
- [x] 1.3 Enforce that `klenba-core` has no I/O dependencies (no filesystem, network, database or async runtime crates) and forbids `unsafe`; verify with `#![forbid(unsafe_code)]` and a dependency review noted in the crate README
- [ ] 1.4 Add a Forgejo Actions workflow at `.forgejo/workflows/ci.yml` that runs `cargo fmt --check`, `cargo clippy --workspace -- -D warnings` and `cargo test --workspace` on every push and pull request, inside the official `rust` container image with the toolchain from `rust-toolchain.toml`, using no third-party actions beyond checkout and `runs-on: ubuntu-latest` (the label of the registered Forgejo runners); verify a pushed commit shows a green run on the forge
- [ ] 1.5 Add a `cargo-deny` configuration that fails on security advisories, disallowed licenses and dependency sources other than crates.io, and run `cargo deny check` as a step in the CI workflow; verify it passes locally and in the CI run

## 2. Core primitives and format document

- [x] 2.1 Add secret key, `KeyId` (128-bit), `EntryId` (128-bit, all-zero root) and `NamespaceId` types, with secret types that zero memory on drop and redact themselves in `Debug`; verify with unit tests that `format!("{:?}")` output contains no key bytes (spec: Secret key handling)
- [x] 2.2 Add a single secure random source used by all key, ID and nonce generation, and a core error type distinguishing integrity, key mismatch, unsupported version, malformed input, parameter and checksum errors; verify with unit tests for each error variant's display text
- [x] 2.3 Create `docs/format.md` with the overview, notation, threat model (what the server can and cannot see) and versioning policy; verify the document reviews cleanly against design.md Context and D6

## 3. Encrypted envelope

- [x] 3.1 Implement envelope encoding and parsing (version, algorithm, `key_id`, nonce, ciphertext and tag) with XChaCha20-Poly1305 and random nonces; verify tests for the n + 58 size, differing ciphertexts for equal plaintexts, and reading `key_id` without decrypting
- [x] 3.2 Implement the chunk, metadata and wrapped-key contexts and associated-data construction; verify tests that swapped chunk IDs, swapped entry or revision, and cross-purpose decryption all fail
- [x] 3.3 Implement rejection of tampered, wrong-key, mismatched `key_id`, unknown version or algorithm, and truncated envelopes, returning no partial plaintext; verify a test that flips every byte position of a sample envelope and expects failure each time
- [x] 3.4 Document the envelope layout, algorithm registry and context labels in `docs/format.md`; verify the documented byte offsets match a test that parses a hand-built envelope

## 4. Key hierarchy

- [x] 4.1 Implement Argon2id parameters (default 64 MiB / 3 / 4, stored with a 16-byte salt) and minimum enforcement; verify tests that stored parameters are used and weaker parameters are refused
- [x] 4.2 Implement password derivation (Argon2id then HKDF-SHA256 to auth key and KEK) and recovery key derivation (HKDF only) with distinct labels; verify tests for determinism, salt sensitivity, and that all four derived keys are pairwise different
- [x] 4.3 Implement recovery key encoding as 24 BIP39 English words with lenient parsing (case, whitespace, 4-letter prefixes) and checksum errors; verify round-trip, lenient-input and single-word-substitution tests
- [x] 4.4 Implement account key generation producing the recovery key, the password and recovery auth keys, and a key bundle that holds no auth keys (salt, params, master key wrapped twice, namespace key and X25519 private key wrapped under the master key, public key in plaintext) with a deterministic CBOR encoding for the bundle; verify tests that two accounts share no keys and a bundle round-trips through encoding
- [x] 4.5 Implement unlock with password and with recovery key, and namespace key and private key unwrapping; verify tests that both unlocks yield the same master key, a wrong password yields an authentication error, and the wrapped private key cannot be unwrapped as the namespace key
- [x] 4.6 Implement namespace subkey derivation (content, metadata, name-tag, dedup); verify tests that the subkeys are pairwise different, differ from the namespace key, and are stable across calls
- [x] 4.7 Implement password change, recovery (reset password from recovery key) and recovery key regeneration; verify tests that the new secret unlocks, the old secret fails, and data encrypted before the change still decrypts
- [x] 4.8 Document the key hierarchy, HKDF labels, Argon2 defaults and minimums, recovery key encoding and key bundle format in `docs/format.md`; verify every label string in the document matches the constants in code via a test that reads both

## 5. Content chunking

- [x] 5.1 Implement streaming content-defined chunking (min 512 KiB, average 2 MiB, max 8 MiB) with the gear table seeded from the namespace dedup key; verify tests for size bounds, lossless concatenation, single-chunk small files, zero-chunk empty files, and determinism
- [x] 5.2 Verify keyed boundaries and edit locality with tests: a 64 MiB random file chunked under two keys yields different size sequences, and a 1-byte insertion near the start keeps at least 75% of chunk IDs
- [x] 5.3 Implement chunk IDs (keyed BLAKE3 under the dedup key), chunk encryption with the content key, and decrypt-then-verify on read; verify tests for same-namespace equality, cross-namespace difference, difference from unkeyed hashes, and rejection of a chunk whose recomputed ID mismatches
- [x] 5.4 Verify bounded memory with a test that chunks a generated stream several times larger than the maximum chunk size while tracking peak buffered bytes
- [x] 5.5 Document the chunking algorithm, parameters, gear-table seeding and chunk ID construction in `docs/format.md`; verify the documented parameters match the code constants

## 6. Entry naming and metadata

- [x] 6.1 Implement name validation with a distinct reason per rule; verify tests for the accepted and rejected examples in the entry-naming spec, including reserved names with extensions and a 256-byte name
- [x] 6.2 Implement normalization (NFC then default full case folding) and name tags (keyed BLAKE3 over parent ID and normalized name); verify tests for NFC/NFD equality, case equality, and differing tags across parents and namespaces
- [x] 6.3 Implement entry metadata (name, kind, size, mtime_ns, executable) with deterministic CBOR, unknown-field tolerance and required-field checks, encrypted in the metadata context; verify tests for byte-identical re-encoding, forward compatibility, missing-field rejection, original-name preservation and round-trip decryption
- [x] 6.4 Document validation rules, normalization, name tags and the metadata schema in `docs/format.md`; verify the documented rule list matches the validation test cases

## 7. Shared types and integration

- [x] 7.1 Define the shared data types exchanged between client and server (entry, revision, chunk reference, key bundle) without any transport or endpoint definitions; verify they compile from both the server and client skeleton crates
- [x] 7.2 Generate committed test vectors (fixed keys, salts and nonces in, exact bytes out) for key derivation, envelopes, chunk IDs, name tags and metadata, and add tests that check the code against them; verify the vectors test passes and the vectors are referenced from `docs/format.md`
- [x] 7.3 Add an end-to-end test: create an account, encrypt a multi-chunk file and its metadata, change the password, recover with the recovery key, then decrypt and compare byte-for-byte; verify it passes under `cargo test --workspace`
- [x] 7.4 Prepare a crypto review checklist in `docs/format.md` (primitives, labels, AD construction, nonce handling, known limitations) ready to hand to an external reviewer; verify every design.md Risks entry is covered
