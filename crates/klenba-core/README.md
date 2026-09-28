# klenba-core

The single implementation of klenba's format, shared by the server and the client:
the key hierarchy, the encrypted envelope, content chunking, entry naming and metadata,
and the data types both sides exchange. The format itself is specified in
[`docs/format.md`](../../docs/format.md); this crate implements it.

## Rules

- **No I/O.** No filesystem, network, database, process or async-runtime code or
  dependencies. The crate takes bytes and keys and returns bytes and types. The one
  exception is the operating system's random number generator (`getrandom`), which is
  where keys and nonces come from.
- **No `unsafe`.** Enforced by `#![forbid(unsafe_code)]`. Dependencies may use it; this
  crate may not.
- **Standard primitives only**, from established, widely reviewed crates. No
  cryptography is implemented here beyond composing those primitives as `docs/format.md`
  describes.
- **Every dependency is reviewed.** `tests/dependency_policy.rs` fails when a direct
  dependency is added that is not in the table below, so adding one means updating
  this review.

## Dependency review

| Crate | Why | I/O? |
|---|---|---|
| `argon2` | Argon2id password stretching (RustCrypto) | No |
| `bip39` | Recovery key word list, encoding and checksum only (no seed derivation) | No |
| `blake3` | Keyed hashes for chunk IDs and name tags; chunker gear table | No |
| `caseless` | Unicode default full case folding for name normalization (Unicode 16) | No |
| `chacha20poly1305` | XChaCha20-Poly1305 for every envelope (RustCrypto) | No |
| `getrandom` | Operating system randomness for keys, IDs and nonces | OS RNG only |
| `hkdf` | HKDF key derivation (RustCrypto) | No |
| `sha2` | SHA-256 for HKDF (RustCrypto) | No |
| `unicode-normalization` | NFC normalization of names and passwords (Unicode 17) | No |
| `x25519-dalek` | X25519 keypair, generated now and reserved for sharing | No |
| `zeroize` | Erasing secrets from memory on drop | No |

Transitive dependencies were checked with `cargo tree -p klenba-core -e normal`: they are
the RustCrypto trait and primitive crates, `curve25519-dalek`, `bitcoin_hashes` (SHA-256
for the BIP39 checksum), `serde` (pulled in by `bip39`'s `std` feature, unused here),
and `libc` (used by `getrandom`). None of them performs file, network or database I/O.
