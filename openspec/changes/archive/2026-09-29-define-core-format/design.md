# Design

## Context

The repository is empty apart from OpenSpec. See proposal.md for motivation.

This is the first of several changes. Its design also records the system-wide architecture that the core format has to serve, so that later changes (`add-server-foundation`, `add-client-sync`, `add-history-restore`) can refer to it.

### System architecture (v1)

```
  +-----------+   +-----------+   +-----------+
  | client    |   | client    |   | client    |   Linux / macOS
  | ~/Klenba  |   | ~/Klenba  |   | ~/Klenba  |   CLI + daemon
  | state db  |   | state db  |   | state db  |   holds ALL keys
  +-----+-----+   +-----+-----+   +-----+-----+
        |  ciphertext + opaque IDs only  |
        +---------------+----------------+
                        |
              +---------v----------+
              |   klenba-server    |   single binary / Docker
              |  SQLite: users,    |   zero-knowledge: no keys,
              |  devices, ns,      |   no names, no plaintext
              |  mounts, entries,  |
              |  journal, chunks   |
              |  blob store (disk) |
              +--------------------+
```

Decisions that constrain this change:

- The server is the source of truth. Files are only changed through clients.
- Multi-user. Every user owns one **namespace** (a tree plus its own journal), mounted at `/`. Sharing is deferred, but will be added as extra namespaces mounted into several users' trees.
- End-to-end encrypted. The server never sees plaintext content, names, passwords or keys.
- The recovery key is mandatory. If a user loses both the password and the recovery key, their data is lost.
- The tree is ID-based. The server sees `(entry_id, parent_id, name_tag, rev, enc_meta, chunk_ids)`.
- History is kept for 30 days by default. Old revisions are old chunk lists that have not been garbage-collected yet.
- Linux and macOS clients in v1. Names must also be safe on Windows.
- Rust everywhere, in one Cargo workspace.

### What the server can observe (threat model)

The server can see: storage used, number of entries, approximate sizes (chunk count and chunk sizes), tree shape, sync timing and client IPs.
It cannot see: contents, names, exact sizes, mtimes, passwords or keys.
The design does not hide metadata beyond this (no padding, no tree obfuscation).

## Goals / Non-Goals

**Goals:**
- One Rust crate (`klenba-core`) that holds the only implementation of the format, used by both server and client.
- A written format specification (`docs/format.md`) that could be implemented from scratch without reading the Rust code.
- Every ciphertext is bound to its purpose and identity, so the server cannot swap one ciphertext for another without detection.
- The format can support key rotation and sharing later without migrating existing data.

**Non-Goals:**
- Sync API endpoints, transport encoding, authentication sessions and device tokens. These belong to the server change.
- The client state database, file watching and the sync engine.
- Key rotation, sharing and metadata padding. The format leaves room for them but does not implement them.
- OPAQUE or any other PAKE. v1 uses the HKDF split.

## Decisions

### D1. Key hierarchy

```
  password --Argon2id(salt, params)--> stretched (32B)
                                           |
                               HKDF-SHA256 | labels
                    +----------------------+---------------------+
                    v                                            v
            pw_auth_key                                   pw_kek
      (sent to server at login)                                 |
                                                                | wraps
  recovery key (256-bit, 24 words)                              v
       |                                               +----------------+
       +--HKDF--> rk_auth_key (sent on recovery)       |  MASTER KEY    |
       +--HKDF--> rk_kek  ---------------- wraps ----> |  (random 32B)  |
                                                       +-------+--------+
                                                               | wraps
                                +------------------------------+---------+
                                v                                        v
                       NAMESPACE KEY (random 32B)              X25519 private key
                                |                              (public key stored
                    HKDF labels |                               in plaintext)
         +----------+-----------+-----------+
         v          v           v           v
     content    metadata    name-tag      dedup
       key        key         key          key  (also seeds the chunker)
```

- **Argon2id for the password only.** The recovery key already has 256 bits of entropy, so HKDF is enough for it. That also makes recovery fast.
- **Argon2 parameters and salt are stored per user** (on the server, in plaintext) and are not fixed by the format, so they can be raised later. The default is m=64 MiB, t=3, p=4, which is Bitwarden's current default and is still usable on low-end laptops.
- **One HKDF split, auth vs KEK**, so the value that authenticates the user to the server can never decrypt anything. The server stores a hash of each auth key. Alternative considered: OPAQUE, which is stronger (the server never sees an offline-attackable verifier) but adds complexity and has fewer mature Rust implementations. Deferred.
- **Namespace subkeys come from HKDF, not independent random keys.** Wrapping and rotation then only deal with one secret per namespace, while every subkey is still separated by its purpose.
- **Deduplication is scoped to a namespace, not a user.** This refines the earlier "per-user dedup" decision. A chunk encrypted with namespace A's key can't be reused in namespace B, so dedup has to follow the key. In v1 each user has exactly one namespace, so the behaviour is identical to per-user dedup. With sharing, it is the only correct choice.
- **The X25519 keypair is generated at signup and unused in v1.** Sharing will wrap namespace keys to recipients' public keys. Creating the keypair now avoids migrating keys later.
- **Every key has a random 128-bit `key_id`.** Envelopes reference the key by this ID, so a namespace can later hold several key versions (rotation) without the format changing.

### D2. Recovery key encoding

The recovery key is 32 random bytes encoded as 24 BIP39 English words (the last word carries a checksum). BIP39 is used only as a wordlist and encoding; no BIP39 seed derivation is involved. Alternatives considered: 12 words (128 bits), which is easier to write down but doesn't match the 256-bit key size; base32 strings, which are harder to copy by hand without mistakes.

Parsing is lenient: case-insensitive, whitespace-tolerant, and it accepts the unique 4-letter prefixes. A bad checksum is reported as "check the words" and never as a failed login.

### D3. Encrypted envelope

Every ciphertext, whether a chunk, entry metadata or a wrapped key, uses one envelope:

```
  +---------+-----+-----------+-----------+----------------------------+
  | version | alg | key_id    | nonce     | ciphertext || tag          |
  | 1 byte  | 1 B | 16 bytes  | 24 bytes  | n + 16 bytes               |
  +---------+-----+-----------+-----------+----------------------------+
    0x01      0x01 = XChaCha20-Poly1305
```

- **XChaCha20-Poly1305 with random 24-byte nonces.** Nonces this long are safe to generate randomly without a counter, and it's fast in software on every platform. Alternative considered: AES-256-GCM, whose 12-byte nonces are risky to pick at random at this volume and which is slow without hardware AES.
- **Associated data (AD) binds each ciphertext to its context.** AD = the header bytes (version, alg, key_id) + a purpose label + the object's identity:
  - chunk: `"klenba/chunk/v1" || chunk_id`
  - metadata: `"klenba/meta/v1" || namespace_id || entry_id || rev`
  - wrapped key: `"klenba/wrap/v1" || wrapped_key_kind || owner_id || key_id`

  Without this, a malicious server could, for example, serve file A's chunk in place of file B's, or swap two entries' metadata, and decryption would still succeed. With AD, decryption fails.
- **Chunk integrity is checked twice.** After decrypting, the client recomputes the keyed chunk ID from the plaintext and compares it to the requested ID.
- The version and alg bytes let a new format or algorithm be introduced later as a new value. Readers must reject values they don't know.

### D4. Content chunking

- **Content-defined chunking (FastCDC)** with min 512 KiB, average 2 MiB and max 8 MiB. An insertion in the middle of a large file then only changes the chunks around it. Alternative considered: fixed-size chunks, which are simpler, but a single inserted byte changes every chunk after it.
- **The chunker's gear table is seeded from the dedup key.** Without a secret seed, the sequence of chunk sizes can fingerprint a known file even though chunk IDs are keyed.
- **Chunk ID = BLAKE3 keyed hash (dedup key, plaintext), 32 bytes.** Deterministic within a namespace, so dedup works; opaque to anyone without the key.
- **Empty files have zero chunks.**
- The chunking parameters are part of format version 1. Changing them later is safe but reduces dedup between old and new data.

### D5. Entry naming and metadata

- **Normalization** (used for name tags and collision checks only; the original name is kept in the encrypted metadata): Unicode NFC, then Unicode default full case folding. This covers macOS's NFD filenames and case-insensitive filesystems.
- **Name tag = BLAKE3 keyed hash (name-tag key, parent_entry_id || normalized_name).** The server enforces uniqueness of `(namespace, parent_id, name_tag)` among live entries. It learns only whether two names are equal, and only within the same folder.
- **Validation** (a name is refused if it fails, so no platform can receive an unusable name): not empty, not `.` or `..`; UTF-8 no longer than 255 bytes; no `/`, `\`, NUL, control characters or `< > : " | ? *`; no trailing space or dot; not a Windows reserved name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`), with or without an extension, compared case-insensitively. The core only reports the rejection; how a client handles a local file with an invalid name is decided in the client change.
- **Encrypted metadata** is a deterministic CBOR map: `{name, kind, size, mtime_ns, executable}`. It is encrypted with the metadata key. CBOR is standardized (RFC 8949) and compact, and has a deterministic encoding, so a non-Rust implementation is possible. Alternatives considered: JSON, which is larger and has no canonical form; bincode or postcard, which are Rust-specific and have no standard.
- **Chunk IDs stay in plaintext** on the entry, next to the encrypted metadata. The server needs them for garbage collection and quotas, and they reveal nothing beyond the sizes it can already see.

### D6. Crate layout

```
  klenba/
  +-- Cargo.toml            (workspace)
  +-- docs/format.md        (normative format spec)
  +-- crates/
      +-- klenba-core/      keys, envelope, chunking, naming, shared types
      +-- klenba-server/    skeleton, depends on core
      +-- klenba-client/    skeleton, depends on core
```

`klenba-core` does no I/O: no filesystem, no network, no database. It takes bytes and keys and returns bytes and types, which keeps it testable and makes it possible to compile it to WASM later.

Only established, audited crates are used for primitives: RustCrypto (`argon2`, `hkdf`, `sha2`, `chacha20poly1305`), `x25519-dalek`, `blake3`, `unicode-normalization`, `caseless` (or an equivalent), and a BIP39 wordlist. Secret keys are wrapped in types that zero their memory on drop (`zeroize`) and never implement `Debug`/`Display` in a way that prints key material.

## Risks / Trade-offs

- [The crypto design has a flaw no one has noticed] → Only standard primitives and constructions; `docs/format.md` written so it can be reviewed independently; test vectors for every construction; external review before real data is stored.
- [A user loses both password and recovery key] → Accepted by design. The client change must make the recovery-key step clear and require confirming three words.
- [A revoked or stolen device already holds the master key] → Known v1 limitation. `key_id` in every envelope allows namespace key rotation later without changing the format.
- [Name tags reveal equal names within a folder, and chunk sizes reveal approximate file sizes] → Accepted and documented in the threat model above.
- [Argon2 parameters are too slow on weak hardware or too weak later] → Stored per user and adjustable when the password changes.
- [Case folding merges names a Linux-only user considers different, e.g. `a.txt` and `A.txt`] → Intentional, because such a folder can't exist on macOS. The client change handles the local collision.
- [Format mistakes discovered after data exists] → Version and alg bytes in every envelope; readers reject unknown versions instead of guessing.

## Migration Plan

Greenfield; nothing to migrate. From the moment real data is stored with format version 1, any format change must be a new version that readers accept alongside v1, never an in-place edit.

## Open Questions

- The exact choice between `caseless` and a hand-written case-folding table, and between BIP39 crates. These are implementation details within the decisions above.
- Whether Argon2 defaults should be tuned after benchmarking on the slowest target machine.
