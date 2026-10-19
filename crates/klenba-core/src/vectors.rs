//! Known-answer tests against the committed test vectors in `vectors/format-v1.json`.
//!
//! The vectors are fixed inputs and the exact bytes format version 1 produces from them,
//! for anyone implementing the format independently. This test fails if the code ever
//! produces different bytes. To (re)write the file after an intended format change:
//! `KLENBA_WRITE_VECTORS=1 cargo test -p klenba-core vectors`.

use serde_json::{Value as Json, json};

use crate::backup::{self, BackupKey};

use crate::chunking::{Chunker, chunk_id, gear_table};
use crate::envelope::{self, ALG_XCHACHA20_POLY1305, Context, VERSION_1, WrappedKeyKind};
use crate::keys::bundle::{
    KeyBundle, PasswordSlot, RecoverySlot, WrappedKeyPair, WrappedNamespaceKey,
};
use crate::keys::{
    Argon2Params, MasterKey, NamespaceKey, NamespaceKeys, PasswordKeys, RecoveryKey, public_key_of,
};
use crate::metadata::EntryMetadata;
use crate::naming::{name_tag, normalize};
use crate::secret::Secret32;
use crate::{ChunkId, EntryId, KeyId, NamespaceId, UserId};

const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vectors/format-v1.json");

/// `N` bytes counting up from `start`: easy to reproduce in any language.
fn seq<const N: usize>(start: u8) -> [u8; N] {
    std::array::from_fn(|i| start.wrapping_add(i as u8))
}

fn h(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

fn secret(bytes: [u8; 32]) -> Secret32 {
    Secret32::from_slice(&bytes).unwrap()
}

fn namespace_keys() -> NamespaceKeys {
    NamespaceKey::from_parts(
        NamespaceId::from_bytes(seq(0x10)),
        KeyId::from_bytes(seq(0x20)),
        secret(seq(0x40)),
    )
    .subkeys()
}

fn password_vectors() -> Json {
    let salt: [u8; 16] = seq(0x00);
    let cases = [
        ("correct horse battery staple", Argon2Params::MINIMUM),
        ("p\u{e4}ssw\u{f6}rd", Argon2Params::DEFAULT),
    ];
    cases
        .iter()
        .map(|(password, params)| {
            let keys = PasswordKeys::derive(password, &salt, *params).unwrap();
            json!({
                "password": password,
                "salt": h(&salt),
                "memory_kib": params.memory_kib,
                "iterations": params.iterations,
                "parallelism": params.parallelism,
                "auth_key": h(keys.auth.as_bytes()),
                "kek": h(keys.kek.expose()),
            })
        })
        .collect()
}

fn recovery_vectors() -> Json {
    [[0x7f; 32], seq::<32>(0x80)]
        .iter()
        .map(|entropy| {
            let key = RecoveryKey::from_secret(secret(*entropy));
            json!({
                "entropy": h(entropy),
                "words": key.phrase().as_str(),
                "auth_key": h(key.auth_key().as_bytes()),
                "kek": h(key.kek().expose()),
            })
        })
        .collect()
}

fn namespace_vectors() -> Json {
    let keys = namespace_keys();
    json!({
        "namespace_id": h(&seq::<16>(0x10)),
        "key_id": h(&seq::<16>(0x20)),
        "namespace_key": h(&seq::<32>(0x40)),
        "content": h(keys.content.expose()),
        "metadata": h(keys.metadata.expose()),
        "name_tag": h(keys.name_tag.expose()),
        "dedup": h(keys.dedup.expose()),
    })
}

fn envelope_vectors() -> Json {
    let key = secret(seq(0xa0));
    let key_id = KeyId::from_bytes(seq(0xc0));
    let nonce: [u8; 24] = seq(0xd0);
    let bound_header: Vec<u8> = [VERSION_1, ALG_XCHACHA20_POLY1305]
        .into_iter()
        .chain(*key_id.as_bytes())
        .collect();
    let cases: [(Json, Context, Vec<u8>); 3] = [
        (
            json!({"purpose": "chunk", "chunk_id": h(&seq::<32>(0x01))}),
            Context::Chunk {
                chunk_id: ChunkId::from_bytes(seq(0x01)),
            },
            b"klenba chunk".to_vec(),
        ),
        (
            json!({
                "purpose": "metadata",
                "namespace_id": h(&seq::<16>(0x10)),
                "entry_id": h(&seq::<16>(0x30)),
                "rev": 7,
            }),
            Context::Metadata {
                namespace_id: NamespaceId::from_bytes(seq(0x10)),
                entry_id: EntryId::from_bytes(seq(0x30)),
                rev: 7,
            },
            b"klenba metadata".to_vec(),
        ),
        (
            json!({
                "purpose": "wrapped_key",
                "kind": WrappedKeyKind::Namespace as u8,
                "owner": h(&seq::<16>(0x50)),
                "key_id": h(&seq::<16>(0x60)),
            }),
            Context::WrappedKey {
                kind: WrappedKeyKind::Namespace,
                owner: UserId::from_bytes(seq(0x50)),
                key_id: KeyId::from_bytes(seq(0x60)),
            },
            seq::<32>(0x70).to_vec(),
        ),
    ];
    cases
        .into_iter()
        .map(|(description, context, plaintext)| {
            json!({
                "key": h(key.expose()),
                "key_id": h(key_id.as_bytes()),
                "nonce": h(&nonce),
                "context": description,
                "associated_data": h(&context.associated_data(&bound_header)),
                "plaintext": h(&plaintext),
                "envelope": h(&envelope::seal_with_nonce(&key, key_id, &context, nonce, &plaintext)),
            })
        })
        .collect()
}

fn chunking_vectors() -> Json {
    let keys = namespace_keys();
    let input_label = "klenba chunking test input";
    let input_len = 12 * 1024 * 1024 + 1234;
    let mut input = vec![0u8; input_len];
    blake3::Hasher::new()
        .update(input_label.as_bytes())
        .finalize_xof()
        .fill(&mut input);
    let mut chunks = Vec::new();
    let mut offset = 0;
    let mut chunker = Chunker::new(&keys);
    let mut record = |c: crate::chunking::Chunk| {
        chunks.push(json!({"offset": offset, "len": c.data.len(), "id": h(c.id.as_bytes())}));
        offset += c.data.len();
    };
    chunker.update(&input, &mut record);
    chunker.finish(&mut record);
    let gear = gear_table(&keys);
    json!({
        "namespace_key": h(&seq::<32>(0x40)),
        "input": format!("first {input_len} bytes of the BLAKE3 XOF of \"{input_label}\""),
        "gear_table_first_4": gear[..4].iter().map(|g| format!("{g:016x}")).collect::<Vec<_>>(),
        "gear_table_last": format!("{:016x}", gear[255]),
        "chunks": chunks,
        "chunk_ids": [
            {"plaintext": h(b"hello, klenba"), "id": h(chunk_id(&keys, b"hello, klenba").as_bytes())},
            {"plaintext": "", "id": h(chunk_id(&keys, b"").as_bytes())},
        ],
    })
}

fn name_tag_vectors() -> Json {
    let keys = namespace_keys();
    let folder = EntryId::from_bytes(seq(0x90));
    let cases = [
        (EntryId::ROOT, "README.md"),
        (EntryId::ROOT, "readme.md"),
        (folder, "README.md"),
        (folder, "Stra\u{df}e"),
        (folder, "cafe\u{301}"),
    ];
    cases
        .iter()
        .map(|(parent, name)| {
            json!({
                "parent_id": h(parent.as_bytes()),
                "name": name,
                "normalized": normalize(name),
                "name_tag": h(name_tag(&keys, *parent, name).as_bytes()),
            })
        })
        .collect()
}

fn metadata_vectors() -> Json {
    let keys = namespace_keys();
    let entry_id = EntryId::from_bytes(seq(0x30));
    let nonce: [u8; 24] = seq(0xd0);
    [
        EntryMetadata::file("README.md", 1234, 1_727_000_000_123_456_789, true),
        EntryMetadata::dir("Photos", -1),
    ]
    .iter()
    .map(|meta| {
        let cbor = meta.encode().unwrap();
        let context = Context::Metadata {
            namespace_id: keys.namespace_id,
            entry_id,
            rev: 3,
        };
        json!({
            "name": meta.name,
            "kind": if meta.kind == crate::metadata::EntryKind::File { "file" } else { "dir" },
            "size": meta.size,
            "mtime_ns": meta.mtime_ns,
            "executable": meta.executable,
            "cbor": h(&cbor),
            "entry_id": h(entry_id.as_bytes()),
            "rev": 3,
            "nonce": h(&nonce),
            "envelope": h(&envelope::seal_with_nonce(&keys.metadata, keys.key_id, &context, nonce, &cbor)),
        })
    })
    .collect()
}

fn x25519_vectors() -> Json {
    let private: [u8; 32] = seq(0x11);
    json!({"private_key": h(&private), "public_key": h(&public_key_of(&secret(private)))})
}

fn key_bundle_vectors() -> Json {
    let bundle = KeyBundle {
        user_id: UserId::from_bytes(seq(0x01)),
        master_key_id: KeyId::from_bytes(seq(0x02)),
        password: PasswordSlot {
            salt: seq(0x03),
            params: Argon2Params::MINIMUM,
            key_id: KeyId::from_bytes(seq(0x04)),
            wrapped_master: vec![0xaa; 90],
        },
        recovery: RecoverySlot {
            key_id: KeyId::from_bytes(seq(0x05)),
            wrapped_master: vec![0xbb; 90],
        },
        namespace_keys: vec![WrappedNamespaceKey {
            namespace_id: NamespaceId::from_bytes(seq(0x06)),
            key_id: KeyId::from_bytes(seq(0x07)),
            wrapped: vec![0xcc; 90],
        }],
        keypair: WrappedKeyPair {
            key_id: KeyId::from_bytes(seq(0x08)),
            public_key: seq(0x09),
            wrapped_private: vec![0xdd; 90],
        },
        generation: 0,
        mac: None,
    };
    json!({
        "description": "user_id, master_key_id, salt, key IDs and public key count up from \
                        01..09 as 16/32-byte sequences; wrapped keys are 90 bytes of aa, bb, cc, dd; \
                        Argon2 parameters are the minimum (19456 KiB, 2, 1)",
        "cbor": h(&bundle.encode()),
    })
}

fn key_bundle_v2_vectors() -> Json {
    let Json::String(v1) = &key_bundle_vectors()["cbor"] else {
        panic!("the version 1 vector is hex")
    };
    let v1 = KeyBundle::decode(&hex::decode(v1).unwrap()).unwrap();
    let master_secret: [u8; 32] = seq(0x0a);
    let master = MasterKey::from_storage_bytes(v1.user_id, v1.master_key_id, &master_secret);
    let bundle = v1.sealed(&master, 3);
    json!({
        "description": "the version 1 bundle above, at generation 3, with its MAC keyed from \
                        the master key 0a..29",
        "master_key": h(&master_secret),
        "generation": 3,
        "mac": h(&bundle.mac.unwrap()),
        "cbor": h(&bundle.encode()),
    })
}

fn backup_vectors() -> Json {
    let key_bytes: [u8; 32] = seq(0xb0);
    let key = BackupKey::parse(&h(&key_bytes)).unwrap();
    let nonce: [u8; 24] = seq(0xd0);
    let taken_at = 1_790_823_600;
    let name = backup::name::for_time(taken_at);
    let contents = b"klenba backup contents";
    let object = |version| {
        h(&backup::format::seal_with_nonce(
            &key, &name, version, taken_at, nonce, contents,
        ))
    };
    json!({
        "description": "the same contents sealed as a home server backup (version 1) and a \
                        Worker backup (version 2)",
        "key": h(&key_bytes),
        "name": name,
        "taken_at": taken_at,
        "nonce": h(&nonce),
        "contents": h(contents),
        "server": object(backup::format::SERVER),
        "worker": object(backup::format::WORKER),
    })
}

fn backup_stream_vectors() -> Json {
    let key_bytes: [u8; 32] = seq(0xb0);
    let key = BackupKey::parse(&h(&key_bytes)).unwrap();
    let prefix: [u8; 16] = seq(0xd0);
    let taken_at = 1_790_823_600;
    let name = backup::name::for_time(taken_at);
    let segments: [&[u8]; 3] = [b"Ma manifest", b"Pa page", b"E"];
    let (mut sealer, header) =
        backup::format::Sealer::with_prefix(&key, &name, backup::format::STREAM, taken_at, prefix);
    let mut object = header;
    for contents in &segments[..2] {
        object.extend_from_slice(&sealer.segment(contents).unwrap());
    }
    object.extend_from_slice(&sealer.finish(segments[2]).unwrap());
    json!({
        "description": "three segments sealed as a streamed Worker backup (version 3), the \
                        last marked last",
        "key": h(&key_bytes),
        "name": name,
        "taken_at": taken_at,
        "nonce_prefix": h(&prefix),
        "segments": segments.iter().map(|s| h(s)).collect::<Vec<_>>(),
        "object": h(&object),
    })
}

fn compute() -> Json {
    json!({
        "format_version": 1,
        "about": "Fixed inputs and the exact bytes klenba format version 1 produces. \
                  Hex is lowercase. See docs/format.md.",
        "password": password_vectors(),
        "recovery_key": recovery_vectors(),
        "namespace_subkeys": namespace_vectors(),
        "envelope": envelope_vectors(),
        "chunking": chunking_vectors(),
        "name_tag": name_tag_vectors(),
        "metadata": metadata_vectors(),
        "x25519": x25519_vectors(),
        "key_bundle": key_bundle_vectors(),
        "key_bundle_v2": key_bundle_v2_vectors(),
        "backup": backup_vectors(),
        "backup_stream": backup_stream_vectors(),
    })
}

#[test]
fn code_matches_committed_vectors() {
    let computed = compute();
    if std::env::var_os("KLENBA_WRITE_VECTORS").is_some() {
        let pretty = serde_json::to_string_pretty(&computed).unwrap() + "\n";
        std::fs::write(PATH, pretty).unwrap();
    }
    let committed = std::fs::read_to_string(PATH)
        .expect("vectors file missing; create it with KLENBA_WRITE_VECTORS=1");
    let committed: Json = serde_json::from_str(&committed).unwrap();
    for (section, expected) in committed.as_object().unwrap() {
        assert!(
            computed.get(section) == Some(expected),
            "test vector section `{section}` no longer matches the code"
        );
    }
    assert_eq!(committed, computed);
}
