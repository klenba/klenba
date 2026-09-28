//! The whole format from the outside: sign up, store a file, change the password,
//! recover with the recovery key on a new device, and read the file back.

use std::collections::HashMap;

use klenba_core::chunking::{chunk_all, decrypt_chunk, encrypt_chunk};
use klenba_core::keys::{Argon2Params, KeyBundle, RecoveryKey, create_account};
use klenba_core::metadata::EntryMetadata;
use klenba_core::naming::{name_tag, validate};
use klenba_core::types::{ChunkRef, Entry, Revision};
use klenba_core::{ChunkId, EntryId, Error, NamespaceId, UserId};

/// What the server holds: only ciphertext and opaque IDs.
#[derive(Default)]
struct Server {
    bundle: Vec<u8>,
    chunks: HashMap<ChunkId, Vec<u8>>,
    entries: Vec<Entry>,
}

fn pseudo_random(len: usize, mut state: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

#[test]
fn sign_up_store_change_password_recover_and_read_back() {
    let params = Argon2Params::MINIMUM;
    let (user_id, namespace_id) = (UserId::random(), NamespaceId::random());
    let mut server = Server::default();

    // Device 1: sign up.
    let account = create_account(user_id, namespace_id, "first password", params).unwrap();
    let recovery_words = account.recovery_key.to_words().join(" ");
    server.bundle = account.bundle.encode();

    // Device 1: store a multi-chunk file.
    let bundle = KeyBundle::decode(&server.bundle).unwrap();
    let master = bundle
        .unlock_with_password(&bundle.password_keys("first password").unwrap())
        .unwrap();
    let keys = bundle
        .namespace_key(&master, namespace_id)
        .unwrap()
        .subkeys();
    let contents = pseudo_random(20 * 1024 * 1024 + 12_345, 7);
    let name = "Quarterly Report.pdf";
    validate(name).unwrap();

    let chunks = chunk_all(&keys, &contents);
    assert!(
        chunks.len() > 2,
        "expected several chunks, got {}",
        chunks.len()
    );
    let mut refs = Vec::new();
    for chunk in &chunks {
        let sealed = encrypt_chunk(&keys, chunk);
        refs.push(ChunkRef {
            id: chunk.id,
            encrypted_len: sealed.len() as u32,
        });
        server.chunks.insert(chunk.id, sealed);
    }
    let entry_id = EntryId::random();
    let metadata = EntryMetadata::file(
        name,
        contents.len() as u64,
        1_727_000_000_000_000_000,
        false,
    );
    server.entries.push(Entry {
        namespace_id,
        entry_id,
        parent_id: EntryId::ROOT,
        name_tag: name_tag(&keys, EntryId::ROOT, name),
        current: Revision {
            rev: 1,
            encrypted_metadata: metadata.encrypt(&keys, entry_id, 1).unwrap(),
            chunks: refs,
        },
        deleted: false,
    });

    // The server sees neither the name nor the contents.
    for chunk in &chunks {
        let sealed = &server.chunks[&chunk.id];
        let sample = &chunk.data[..32];
        assert!(!sealed.windows(sample.len()).any(|w| w == sample));
    }
    let meta_bytes = &server.entries[0].current.encrypted_metadata;
    assert!(!meta_bytes.windows(9).any(|w| w == b"Quarterly"));

    // Device 1: change the password.
    let (bundle, _new_auth) = bundle
        .change_password(&master, "second password", params)
        .unwrap();
    server.bundle = bundle.encode();

    // Device 2: forgot the password, recovers with the words, sets a third one.
    let bundle = KeyBundle::decode(&server.bundle).unwrap();
    let forgotten = bundle.password_keys("first password").unwrap();
    assert_eq!(
        bundle.unlock_with_password(&forgotten).unwrap_err(),
        Error::Authentication
    );
    let recovery_key = RecoveryKey::parse(&recovery_words.to_uppercase()).unwrap();
    let (bundle, _auth) = bundle
        .reset_password(&recovery_key, "third password", params)
        .unwrap();
    server.bundle = bundle.encode();

    // Device 2: unlock with the new password and read everything back.
    let bundle = KeyBundle::decode(&server.bundle).unwrap();
    let master = bundle
        .unlock_with_password(&bundle.password_keys("third password").unwrap())
        .unwrap();
    let keys = bundle
        .namespace_key(&master, namespace_id)
        .unwrap()
        .subkeys();
    let entry = &server.entries[0];
    let read_meta = EntryMetadata::decrypt(
        &keys,
        entry.entry_id,
        entry.current.rev,
        &entry.current.encrypted_metadata,
    )
    .unwrap();
    assert_eq!(read_meta, metadata);
    assert_eq!(
        entry.name_tag,
        name_tag(&keys, entry.parent_id, &read_meta.name)
    );

    let mut read_back = Vec::with_capacity(contents.len());
    for chunk in &entry.current.chunks {
        let sealed = &server.chunks[&chunk.id];
        assert_eq!(sealed.len() as u32, chunk.encrypted_len);
        read_back.extend_from_slice(&decrypt_chunk(&keys, chunk.id, sealed).unwrap());
    }
    assert!(read_back == contents, "file read back differs");
}
