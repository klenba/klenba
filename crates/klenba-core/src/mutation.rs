//! Every decoder, fed valid encodings with random damage: bits flipped, bytes changed,
//! inserted or removed, the end cut off, pieces of one spliced into another. None may
//! panic, hang or allocate without bound; each answers an error or a value.
//!
//! Starting from valid encodings reaches the maps, nested values and fields that random
//! bytes alone never do. Deterministic, so a failure reproduces, and plain `cargo test`
//! runs it, as cargo-fuzz's targets would need a nightly toolchain to.

use crate::backup::{BackupKey, format as backup_format, name as backup_name};
use crate::envelope::{self, Context, WrappedKeyKind};
use crate::keys::bundle::KeyBundle;
use crate::keys::{Argon2Params, RecoveryKey, create_account};
use crate::metadata::EntryMetadata;
use crate::secret::Secret32;
use crate::{ChunkId, EntryId, KeyId, NamespaceId, UserId, cbor};

/// How many damaged inputs each decoder gets.
const ROUNDS: usize = 10_000;

/// xorshift64*: enough randomness for choosing damage, the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// One to four kinds of damage to `input`, sometimes with a piece of `other` spliced in.
fn damage(rng: &mut Rng, input: &[u8], other: &[u8]) -> Vec<u8> {
    let mut out = input.to_vec();
    for _ in 0..=rng.below(4) {
        match rng.below(7) {
            0 if !out.is_empty() => {
                let at = rng.below(out.len());
                out[at] ^= 1 << rng.below(8);
            }
            1 if !out.is_empty() => {
                let at = rng.below(out.len());
                out[at] = rng.next() as u8;
            }
            2 => {
                let at = rng.below(out.len() + 1);
                for _ in 0..=rng.below(8) {
                    out.insert(at, rng.next() as u8);
                }
            }
            3 if !out.is_empty() => {
                let at = rng.below(out.len());
                let end = (at + 1 + rng.below(16)).min(out.len());
                out.drain(at..end);
            }
            4 => out.truncate(rng.below(out.len() + 1)),
            5 if !other.is_empty() => {
                let from = rng.below(other.len());
                let end = (from + 1 + rng.below(32)).min(other.len());
                let at = rng.below(out.len() + 1);
                out.splice(at..at, other[from..end].iter().copied());
            }
            // Values that claim to be long or deep: CBOR's 8-byte length and nesting.
            _ => {
                let at = rng.below(out.len() + 1);
                let claim: &[u8] = if rng.below(2) == 0 {
                    &[0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]
                } else {
                    &[0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81, 0x81]
                };
                out.splice(at..at, claim.iter().copied());
            }
        }
    }
    out
}

/// Runs `decode` on `ROUNDS` damaged copies of the seeds.
fn never_panics(seed: u64, seeds: &[Vec<u8>], mut decode: impl FnMut(&[u8])) {
    let mut rng = Rng(seed);
    for seed in seeds {
        decode(seed);
    }
    for _ in 0..ROUNDS {
        let input = &seeds[rng.below(seeds.len())];
        let other = &seeds[rng.below(seeds.len())];
        decode(&damage(&mut rng, input, other));
    }
}

fn bundles() -> Vec<Vec<u8>> {
    let account = create_account(
        UserId::random(),
        NamespaceId::random(),
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let v1 = KeyBundle {
        generation: 0,
        mac: None,
        ..account.bundle.clone()
    };
    vec![account.bundle.encode(), v1.encode()]
}

#[test]
fn key_bundles() {
    never_panics(1, &bundles(), |bytes| {
        let _ = KeyBundle::decode(bytes);
    });
}

#[test]
fn metadata() {
    let seeds = vec![
        EntryMetadata::dir("Photos", 1).encode().unwrap(),
        EntryMetadata::file("report.pdf", 123_456, -5, true)
            .encode()
            .unwrap(),
    ];
    never_panics(2, &seeds, |bytes| {
        let _ = EntryMetadata::decode(bytes);
    });
}

#[test]
fn cbor_of_any_shape() {
    let mut seeds = bundles();
    seeds.push(vec![0x81; 15].into_iter().chain([0x00]).collect());
    never_panics(3, &seeds, |bytes| {
        let _ = cbor::decode(bytes);
    });
}

#[test]
fn envelopes() {
    let key = Secret32::random();
    let key_id = KeyId::random();
    let contexts = [
        Context::Chunk {
            chunk_id: ChunkId::from_bytes([1; 32]),
        },
        Context::Metadata {
            namespace_id: NamespaceId::random(),
            entry_id: EntryId::random(),
            rev: 3,
        },
        Context::WrappedKey {
            kind: WrappedKeyKind::Namespace,
            owner: UserId::random(),
            key_id: KeyId::random(),
        },
    ];
    let seeds: Vec<Vec<u8>> = contexts
        .iter()
        .map(|context| envelope::seal(&key, key_id, context, b"some plaintext"))
        .collect();
    never_panics(4, &seeds, |bytes| {
        let _ = envelope::parse_header(bytes);
        for context in &contexts {
            let _ = envelope::open(&key, key_id, context, bytes);
        }
    });
}

#[test]
fn backups() {
    let key = BackupKey::random();
    let name = backup_name::for_time(1_790_823_600);
    let seeds = vec![
        backup_format::seal(&key, &name, backup_format::SERVER, 1_790_823_600, &[7; 64]),
        backup_format::seal(&key, &name, backup_format::WORKER, 1_790_823_600, b"{}"),
    ];
    never_panics(5, &seeds, |bytes| {
        for version in [backup_format::SERVER, backup_format::WORKER] {
            let _ = backup_format::open(&key, &name, version, bytes);
        }
    });
}

#[test]
fn recovery_keys_as_typed() {
    let account = create_account(
        UserId::random(),
        NamespaceId::random(),
        "pw",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let phrase = account.recovery_key.phrase();
    let seeds = vec![
        phrase.as_bytes().to_vec(),
        phrase.to_uppercase().into_bytes(),
    ];
    never_panics(6, &seeds, |bytes| {
        let _ = RecoveryKey::parse(&String::from_utf8_lossy(bytes));
    });
}
