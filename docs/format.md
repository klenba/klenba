# klenba format, version 1

This document is the normative description of klenba's format: how keys are derived and
wrapped, how every ciphertext is laid out, how files are chunked and named, and how
metadata and key bundles are encoded. It is written so the format can be implemented
from scratch without reading the Rust code. `crates/klenba-core` is the reference
implementation, and `crates/klenba-core/vectors/format-v1.json` holds test vectors for
every construction below (see [Test vectors](#test-vectors)).

The sync protocol (endpoints, transport, sessions) is not part of this document.

## Contents

1. [Overview](#overview)
2. [Notation](#notation)
3. [Threat model](#threat-model)
4. [Versioning](#versioning)
5. [Encrypted envelope](#encrypted-envelope)
6. [Key hierarchy](#key-hierarchy)
7. [Key bundle](#key-bundle)
8. [Content chunking](#content-chunking)
9. [Names](#names)
10. [Entry metadata](#entry-metadata)
11. [Deterministic CBOR](#deterministic-cbor)
12. [Backups](#backups)
13. [Test vectors](#test-vectors)
14. [Crypto review checklist](#crypto-review-checklist)

## Overview

klenba is a file sync service with end-to-end encryption. Clients hold every key. The
server stores ciphertext, opaque identifiers, and wrapped keys it cannot unwrap.

- A **user** owns one **namespace** in v1: a tree of **entries** (files and folders)
  with its own change journal. Sharing will later add namespaces mounted into several
  users' trees; the format already allows for it.
- File contents are split into **chunks**. Each chunk is encrypted on its own and
  stored under an opaque **chunk ID**.
- Each entry has an **entry ID** that never changes, a parent entry ID, a **name tag**
  (so the server can enforce one name per folder), and encrypted **metadata**.
- A user's keys are stored on the server in a **key bundle**, wrapped under keys that
  only the user's password or recovery key can produce.

## Notation

- `||` is byte concatenation.
- `u8(x)` is one byte; `u64be(x)` is eight bytes, big-endian.
- `HKDF(ikm, label)` is HKDF-SHA256 (RFC 5869) with an empty salt, input keying material
  `ikm`, info `label` as UTF-8 bytes, and 32 bytes of output.
- `BLAKE3-keyed(key, data)` is BLAKE3 in keyed-hash mode with a 32-byte key, 32 bytes of
  output. `BLAKE3-derive(context, material)` is BLAKE3 in derive-key mode.
- `AEAD(key, nonce, ad, plaintext)` is XChaCha20-Poly1305: 32-byte key, 24-byte nonce,
  16-byte tag appended to the ciphertext.
- IDs are raw bytes: key IDs, entry IDs, namespace IDs and user IDs are 16 bytes; chunk
  IDs and name tags are 32 bytes. They are shown as lowercase hexadecimal.
- "Random" means from the operating system's cryptographically secure generator.

## Threat model

The server is trusted to store and return data, and to enforce access control. It is
**not** trusted with confidentiality, and the format assumes it may be malicious or
compromised.

| The server can see | The server cannot see |
|---|---|
| Storage used per user | File contents |
| Number of entries and chunks | File and folder names |
| Approximate sizes (chunk count and each chunk's size) | Exact file sizes |
| Tree shape (which entry is inside which) | Modification times, executable bits |
| Whether two names in the same folder are equal | Any name, or equality across folders |
| When and how often each device syncs; client IPs | Passwords, recovery keys, or any key |
| Which entries are folders and which are files | |

The server sees each entry's kind so it can enforce tree rules (only folders have
children, only files have chunks). Tree shape already reveals any folder with
children; the kind adds only whether an empty entry is a folder or a file. The kind is
also inside the encrypted metadata, and clients reject an entry whose two kinds differ.

A malicious server can refuse service, withhold data, or roll back to older data it
has stored. It cannot read data, and it cannot substitute one ciphertext for another
without decryption failing: every ciphertext is bound to its purpose and to the
identity of the object it belongs to (see [Context binding](#context-binding)).

Out of scope for v1: hiding the metadata in the left-hand column (padding, tree
obfuscation), and protecting data on a client device that is itself compromised.

## Versioning

Every envelope starts with a format version byte and an algorithm byte, and the key
bundle carries a version number. Readers **must** reject versions and algorithms they
do not know rather than guess.

Once data exists in format version 1, version 1 never changes. Any change to the bytes
described here (a label, a parameter, a field) is a new version that readers accept
alongside version 1. Unknown **fields** in CBOR maps are the one allowed extension
point: readers ignore them, so later versions can add fields without breaking v1
readers.

## Encrypted envelope

Every ciphertext a client makes (chunks, entry metadata and wrapped keys) uses one
layout. A server's [backups](#backups) have their own.

```text
offset  length  field
0       1       version      0x01
1       1       algorithm    0x01 = XChaCha20-Poly1305
2       16      key_id       the key this was encrypted under
18      24      nonce        random
42      n + 16  ciphertext || tag
```

The overhead is exactly **58 bytes**: an envelope of `n` bytes of plaintext is `n + 58`
bytes long.

### Algorithm registry

| Value | Algorithm |
|---|---|
| `0x01` | XChaCha20-Poly1305, 32-byte key, 24-byte random nonce, 16-byte tag |

### Context binding

Every envelope is sealed and opened with a **context**: a purpose and the identity of
the object it belongs to. The AEAD associated data is

```text
ad = version || algorithm || key_id || u8(len(label)) || label || identity
```

| Purpose | Label | Identity |
|---|---|---|
| Chunk | `klenba/chunk/v1` | chunk ID (32) |
| Metadata | `klenba/meta/v1` | namespace ID (16) `\|\|` entry ID (16) `\|\|` `u64be(rev)` |
| Wrapped key | `klenba/wrap/v1` | `u8(kind)` `\|\|` owner user ID (16) `\|\|` wrapped key's key ID (16) |

Wrapped-key kinds: `1` master key under the password KEK, `2` master key under the
recovery KEK, `3` namespace key under the master key, `4` X25519 private key under the
master key.

Opening an envelope as anything other than what it was sealed as (another chunk ID,
another entry or revision, another purpose, another kind) fails authentication.

### Sealing and opening

Sealing: write the 18-byte bound header, draw a fresh random 24-byte nonce, and append
`AEAD(key, nonce, ad, plaintext)`. Nonces are never reused deliberately; 24 random bytes
make accidental reuse negligible.

Opening checks, in order, and stops at the first failure:

1. Empty input: **malformed**.
2. Version is not `0x01`: **unsupported version**.
3. Algorithm is not `0x01` (or missing): **unsupported algorithm** (or **malformed**).
4. Shorter than 58 bytes: **malformed**.
5. `key_id` is not the ID of the key supplied: **key mismatch**, without decrypting.
6. AEAD verification fails: **integrity**. No plaintext is returned.

The header key ID names the **root** key the envelope was made with: the master key,
a namespace key, or a password or recovery slot. Envelopes made with a namespace
**subkey** (content or metadata) carry the namespace key's ID; the purpose label tells
the subkeys apart.

## Key hierarchy

```text
password --NFC--> Argon2id(salt, params) --> stretched (32 bytes)
    password auth key = HKDF(stretched, "klenba/v1/password/auth")   sent to the server
    password KEK      = HKDF(stretched, "klenba/v1/password/kek")

recovery key (32 random bytes, shown as 24 words)
    recovery auth key = HKDF(recovery key, "klenba/v1/recovery/auth") sent to the server
    recovery KEK      = HKDF(recovery key, "klenba/v1/recovery/kek")

master key (32 random bytes)        wrapped under the password KEK and the recovery KEK
    namespace key (32 random bytes) wrapped under the master key, one per namespace
    X25519 private key              wrapped under the master key (reserved for sharing)

namespace key
    content key  = HKDF(namespace key, "klenba/v1/namespace/content")   encrypts chunks
    metadata key = HKDF(namespace key, "klenba/v1/namespace/metadata")  encrypts metadata
    name-tag key = HKDF(namespace key, "klenba/v1/namespace/name-tag")  keys name tags
    dedup key    = HKDF(namespace key, "klenba/v1/namespace/dedup")     keys chunk IDs,
                                                                        seeds the chunker
```

A version 2 key bundle carries a MAC, keyed by one more key from the master key:

```text
bundle MAC key = HKDF(master key, "klenba/v2/bundle/mac")
```

### Password

The password is normalized to Unicode NFC, then stretched with **Argon2id** (version
0x13) with a 16-byte random salt and 32 bytes of output. The salt and parameters are
stored per user in the key bundle.

| Parameter | Default | Minimum |
|---|---|---|
| Memory | 65536 KiB (64 MiB) | 19456 KiB (19 MiB) |
| Iterations | 3 | 2 |
| Parallelism | 4 | 1 |

Derivation **must** refuse parameters below the minimum, so a tampered bundle cannot
quietly weaken a password. Parameters can be raised whenever the password changes.

The auth key proves the password to the server, which stores only a hash of it. It is
derived under a different label from the KEK and cannot unwrap anything.

### Recovery key

32 random bytes, generated once per account and shown to the user once as **24 words**
of the BIP39 English word list: the 256 bits plus an 8-bit checksum (the first byte of
SHA-256 of the key), split into 24 groups of 11 bits, each indexing the word list. Only
this encoding is borrowed from BIP39; there is no BIP39 seed derivation.

Because the recovery key already has full entropy, it is not stretched. Its auth key
lets a user prove the recovery key to the server (to reset a password); its KEK unwraps
the master key.

Reading a typed recovery key is lenient: case-insensitive, any whitespace between
words, and any prefix of at least 4 letters stands for the word it starts (every word
is unique in its first 4 letters). A wrong word count, a word not in the list, or a bad
checksum is reported as a mistyped recovery key.

### Key IDs

The master key, each namespace key, the X25519 keypair, the password slot and the
recovery slot each have a random 16-byte key ID. A new password gets a new password
slot ID; a regenerated recovery key gets a new recovery slot ID.

### Wrapping

A wrapped key is the envelope of the 32 key bytes:

| Wrapped key | Sealed with | Header key ID | Context |
|---|---|---|---|
| Master key (password) | password KEK | password slot ID | wrap, kind 1, owner, master key ID |
| Master key (recovery) | recovery KEK | recovery slot ID | wrap, kind 2, owner, master key ID |
| Namespace key | master key | master key ID | wrap, kind 3, owner, namespace key ID |
| X25519 private key | master key | master key ID | wrap, kind 4, owner, keypair ID |

`owner` is the user ID. A failed unwrap of the master key is reported as a wrong
password or recovery key. After unwrapping the X25519 private key, the client checks
that it matches the stored public key.

### Operations

- **Create account**: generate the master key, namespace key, keypair and recovery key;
  derive the password keys with a new random salt; produce the key bundle, the recovery
  key (shown once), and both auth keys (sent to the server once).
- **Change password** (needs the master key): new salt, new password slot ID, new
  password auth key, master key re-wrapped. Nothing else changes.
- **Reset password** (needs the recovery key): unwrap the master key with the recovery
  KEK, then change the password as above.
- **Regenerate recovery key** (needs the master key): new recovery key, new recovery
  slot ID, new recovery auth key, master key re-wrapped. The old recovery key stops
  working.

## Key bundle

The key bundle is what the server stores and hands to each new device. It contains no
auth keys. It is a deterministic CBOR map:

| Field | Type | Contents |
|---|---|---|
| `v` | uint | `1` or `2` |
| `user_id` | bytes (16) | |
| `master_key_id` | bytes (16) | |
| `password` | map | `salt` bytes (16), `m_kib` uint, `t` uint, `p` uint, `key_id` bytes (16), `wrapped_master` bytes |
| `recovery` | map | `key_id` bytes (16), `wrapped_master` bytes |
| `namespace_keys` | array of maps | `namespace_id` bytes (16), `key_id` bytes (16), `wrapped` bytes |
| `keypair` | map | `key_id` bytes (16), `public_key` bytes (32), `wrapped_private` bytes |

Version 2 adds two fields:

| Field | Type | Contents |
|---|---|---|
| `generation` | uint | raised by every change of the password or the recovery key; a new account's is `1` |
| `mac` | bytes (32) | keyed BLAKE3 over the version 2 map without `mac`, with the key `HKDF(master key, "klenba/v2/bundle/mac")` |

The MAC covers every other field, so the server can change none of them: not a
namespace ID, a slot or the generation. A reader checks it as soon as it holds the
master key, and refuses the bundle if it does not verify. A client remembers the highest
generation it has unlocked, and refuses a bundle with a lower one, so a server cannot
serve an older bundle to undo a password or recovery-key change. A server refuses an
update whose generation is not higher than the stored one.

A version 1 bundle has neither field, and is read as generation 0. It is written back
unchanged, as version 1, until its next password or recovery-key change, which writes
version 2. The `key_bundle_v2` vector seals the `key_bundle` vector's bundle at
generation 3.

## Content chunking

Files are split with content-defined chunking: FastCDC with normalized chunking
(level 2), using a gear hash and cut masks on the top bits of the hash.

| Parameter | Value |
|---|---|
| Minimum chunk | 524288 bytes (512 KiB) |
| Average chunk | 2097152 bytes (2 MiB) |
| Maximum chunk | 8388608 bytes (8 MiB) |
| Mask before the average | top 23 bits set |
| Mask after the average | top 19 bits set |

**Gear table.** 256 unsigned 64-bit values: the first 2048 bytes of the BLAKE3
derive-key XOF output for context `klenba v1 chunker gear table` and key material the
namespace dedup key, read as 256 little-endian `u64`s. Because the table depends on a
secret key, the sequence of chunk sizes cannot be used to recognize a known file.

**Finding a cut.** For a chunk starting at offset 0 of the remaining data `d` of length
`len`:

```text
hash = 0
for i in MIN .. min(len, MAX):
    hash = (hash << 1) + gear[d[i]]          (wrapping 64-bit arithmetic)
    mask = if i < AVG { MASK_BEFORE } else { MASK_AFTER }
    if hash & mask == 0: cut at i + 1
if no cut: cut at MAX if len >= MAX, otherwise at len (end of file)
```

The first `MIN` bytes of every chunk are never hashed. After a cut, the next chunk
starts with `hash = 0`. Every chunk except the last is between the minimum and maximum
size; an empty file has zero chunks.

**Chunk IDs.** `chunk_id = BLAKE3-keyed(dedup key, chunk plaintext)`. Identical chunks in
one namespace share an ID, so they are stored once; the same chunk in two namespaces has
unrelated IDs, and nobody without the key can compute an ID from known content.

**Chunk encryption.** A chunk is sealed with the namespace content key, the namespace
key's ID in the header, and context `chunk` with its chunk ID. After opening a chunk, a
reader recomputes the chunk ID from the plaintext and rejects the chunk if it differs.

## Names

### Validation

A name is refused if any rule below applies. Every synced name can then exist on
Linux, macOS and Windows.

1. It is empty.
2. It is `.` or `..`.
3. It is longer than 255 bytes of UTF-8.
4. It contains `/`, `\`, NUL, `<`, `>`, `:`, `"`, `|`, `?` or `*`.
5. It contains any other control character (Unicode general category Cc).
6. It ends with a space or a dot.
7. The part before its first dot is a Windows device name, in any case: `CON`, `PRN`,
   `AUX`, `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9` (so `nul.txt` and `aux.tar.gz` are
   refused, while `CONSOLE.txt` and `x.CON` are fine).

### Normalization

For comparing names and computing name tags, a name is normalized to **Unicode NFC**
and then **case-folded** with Unicode default full case folding (`CaseFolding.txt`
statuses C and F). So `café` in composed and decomposed form, `README.md` and
`readme.md`, and `Straße` and `STRASSE` all normalize to the same string. The original
spelling is kept in the entry metadata. The reference implementation uses Unicode 17
normalization data and Unicode 16 case-folding data.

### Name tags

```text
name_tag = BLAKE3-keyed(name-tag key, parent entry ID (16 bytes) || UTF-8(normalize(name)))
```

The server enforces that no two live entries in the same folder share a name tag. It
learns only which names in one folder are equal. The root folder of every namespace
has the all-zero entry ID.

## Entry metadata

Each revision of an entry carries metadata as a deterministic CBOR map:

| Field | Type | Contents |
|---|---|---|
| `name` | text | the name exactly as written (not normalized) |
| `kind` | text | `file` or `dir` |
| `size` | uint | size in bytes; `0` for folders |
| `mtime_ns` | int | modification time, nanoseconds since the Unix epoch (may be negative) |
| `executable` | bool | always `false` for folders |

Readers ignore unknown fields and reject metadata that lacks a required field, has a
field of the wrong type, has an unknown `kind`, describes a folder with a size or an
executable bit, or has a `name` that [Validation](#validation) refuses.

Metadata is sealed with the namespace metadata key, the namespace key's ID in the
header, and context `metadata` with the namespace ID, entry ID and revision number.

## Deterministic CBOR

Metadata and key bundles use the core deterministic encoding of CBOR (RFC 8949, section
4.2.1), restricted to unsigned and negative integers, byte strings, text strings,
arrays, maps and the booleans `true` and `false`:

- integers and lengths in the shortest form;
- definite lengths only;
- map keys sorted by the bytewise order of their encodings (so shorter text keys come
  first), with no duplicates.

Readers reject anything else: floats, tags, `null`, indefinite lengths, non-shortest
forms, unsorted or duplicate keys, invalid UTF-8, trailing bytes, or nesting deeper than
16 levels.

## Backups

A server backs itself up to its chunk bucket, encrypted with a backup key the owner keeps
apart from both: 256 random bits, written as 64 hex digits. The backups hold only what
the server already holds, so file names, contents and keys are still encrypted inside
them under the users' keys.

A backup's name is the UTC time it was taken, as `20261001T030000Z`, and it is stored as
that name with an extension that says whose it is: `.klenba-backup` for the home server,
`.klenba-worker-backup` for a Worker. Each object is:

```text
object = magic "KLBACKUP" (8) | version (1) | nonce (24) | ciphertext || tag (16)
AAD    = magic | version | name
plain  = taken_at (8, big-endian Unix seconds) | contents
```

The cipher is XChaCha20-Poly1305 under the backup key, with a random nonce. The version
says what the contents are:

| Version | Written by | Contents |
|---|---|---|
| 1 | the home server | its server secret (32 bytes), then a copy of its SQLite database |
| 2 | a Worker, until version 3 | its export, the JSON that `klenba-server admin export` also writes |
| 3 | a Worker | the same export, in segments ([Streamed backups](#streamed-backups)) |

Each reader opens only its own version. A backup renamed to pass as another fails
authentication, since its name is in the associated data, and a reader also checks that
`taken_at` matches the name.

### Streamed backups

A Worker's backups are now version 3: sealed in segments, so that neither the Worker
taking one nor the one restoring it holds the whole backup at once.

```text
object  = magic "KLBACKUP" (8) | version (1) = 3 | nonce prefix (16) | segment ...
segment = length (4, big-endian, of sealed) | last (1: 0 or 1) | sealed
sealed  = ciphertext || tag (16)
nonce   = nonce prefix | index (8, big-endian)
AAD     = magic | version | index (8, big-endian) | last (1) | name
plain   = taken_at (8, big-endian Unix seconds) | contents, in segment 0
          contents, in every later segment
```

The cipher is XChaCha20-Poly1305 under the backup key, the nonce prefix random for each
backup, and the index counts segments from 0.

Each segment is bound to its place, to its backup's name, and to whether it ends the
backup. So a reader refuses:

- a segment removed, repeated or moved;
- a backup cut short, since it has no segment marked last;
- bytes after the last segment.

A segment holds at most 16 MiB of sealed bytes. A longer length is refused before
anything is read for it.

Each segment's contents start with a byte that says what they hold:

| Kind | Where | What follows |
|---|---|---|
| `M` | segment 0 only | the manifest, as JSON |
| `P` | between the two | a namespace's ID (16 bytes), then a page of its revisions, as JSON |
| `E` | the last segment only | nothing |

- **The manifest** holds:
  - the export's version and time;
  - the server secret;
  - the accounts, as in an export;
  - for each namespace, what the backup holds of it: its sequence value, its usage, and how many entries, revisions and chunks.
- **A page** holds some of a namespace's revisions, in sequence order, each with its chunk list, and the records of the chunks they use.
- **Order.** Each namespace's pages come together, in the manifest's order.
- **Entries are not stored:** each is its latest revision.

## Test vectors

`crates/klenba-core/vectors/format-v1.json` gives fixed inputs and the exact output
bytes for:

- password derivation (minimum and default Argon2id parameters, including a non-ASCII
  password), and recovery key words, auth keys and KEKs;
- namespace subkeys;
- envelopes in all three contexts, with their associated data;
- the chunker's gear table, the chunk boundaries and IDs of a 12 MiB input, and chunk IDs;
- name normalization and name tags;
- metadata CBOR and encrypted metadata;
- X25519 public key derivation;
- a key bundle encoding;
- a backup sealed as each version, and a streamed backup of three segments.

Inputs are sequences counting up from a starting byte (for example 16 bytes from
`0x10`: `101112...1f`), so they are easy to reproduce. `klenba-core`'s tests check the
code against this file on every run.

## Crypto review checklist

Everything a reviewer should examine, with the reasoning behind each choice.

**Primitives** (all from established implementations; nothing custom):

- [ ] XChaCha20-Poly1305 for all encryption; 24-byte random nonces.
- [ ] Argon2id v0x13 for passwords; defaults 64 MiB / 3 / 4; minimum 19 MiB / 2 / 1
  enforced on every derivation.
- [ ] HKDF-SHA256 with an empty salt for every key split; each input is either uniformly
  random or an Argon2id output.
- [ ] BLAKE3 keyed hashing for chunk IDs and name tags; BLAKE3 derive-key mode for the
  gear table (a different mode from keyed hashing, so no output is shared with chunk IDs).
- [ ] X25519 keypair generated from 32 random bytes; public key checked after unwrapping.

**Labels and domain separation:**

- [ ] Every HKDF label, the BLAKE3 context and the envelope labels are distinct and listed
  in this document; a test checks that the code and this document agree.
- [ ] Each namespace subkey has exactly one purpose.
- [ ] Auth keys and KEKs come from the same secret under different labels; an auth key
  cannot unwrap anything.

**Associated data:**

- [ ] AD covers version, algorithm and key ID, so a header cannot be altered.
- [ ] The label is length-prefixed and each identity has a fixed length per purpose, so
  AD encoding is unambiguous.
- [ ] Chunks are bound to their chunk ID; metadata to namespace, entry and revision;
  wrapped keys to kind, owner and key ID. Swapping any of them fails.
- [ ] Chunk plaintext is re-hashed after decryption and must match its ID.

**Nonces:**

- [ ] Every seal draws a fresh 24-byte random nonce; no counters, no derived nonces.
- [ ] Nonce-reuse risk with random 192-bit nonces is negligible at any realistic volume.

**Known limitations** (accepted for v1):

- [ ] **Undiscovered design flaw.** Mitigated by standard constructions only, this
  document, test vectors, and this review before real data is stored.
- [ ] **Losing both password and recovery key loses the data.** By design; the client
  must make the recovery-key step clear and confirm three words.
- [ ] **A revoked or stolen device keeps the master key.** Revoking its token stops it
  syncing, but it can still decrypt ciphertext it obtains. The key ID in every envelope
  allows namespace key rotation later without a format change.
- [ ] **Metadata leakage.** Name tags reveal equal names within a folder; chunk sizes
  reveal approximate file sizes; tree shape and timing are visible (see
  [Threat model](#threat-model)).
- [ ] **Argon2 parameters.** Too slow on weak hardware or too weak in future; they are
  stored per user and can be raised at a password change. A malicious server could set
  very high parameters to slow clients down; clients may cap them in a later version.
- [ ] **Case folding merges names a Linux user may consider different** (`a.txt` and
  `A.txt`). Intentional: such a folder cannot exist on macOS or Windows.
- [ ] **Unicode versions.** Normalization and case folding depend on Unicode data;
  characters assigned in a future Unicode version could normalize differently in a
  newer implementation. Upgrading those tables is treated as a format change.
- [ ] **Format mistakes found later.** Version and algorithm bytes in every envelope and
  a version in the key bundle; readers reject unknown versions instead of guessing.
