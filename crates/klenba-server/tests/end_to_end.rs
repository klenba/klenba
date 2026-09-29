//! Two devices using the server the way the sync client will, with nothing but
//! `klenba-core` and the protocol client: invite, signup, upload and commit a file, sign
//! in elsewhere and read it back, get woken by a change, resolve a conflict, revoke.

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::{ServerExt, TestServer};
use klenba_client::api::Client;
use klenba_core::chunking::{chunk_all, decrypt_chunk, encrypt_chunk};
use klenba_core::keys::{Argon2Params, KeyBundle, NamespaceKeys, PasswordKeys, create_account};
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming::name_tag;
use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::*;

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

/// Uploads a file's chunks (only those missing) and returns its chunk references.
async fn upload(
    client: &Client,
    ns: NamespaceId,
    keys: &NamespaceKeys,
    data: &[u8],
) -> Vec<ChunkRef> {
    let chunks = chunk_all(keys, data);
    let ids: Vec<_> = chunks.iter().map(|c| c.id).collect();
    let missing = client.missing_chunks(ns, &ids).await.unwrap();
    let mut refs = Vec::new();
    for chunk in &chunks {
        let envelope = encrypt_chunk(keys, chunk);
        refs.push(ChunkRef {
            id: chunk.id,
            len: envelope.len() as u32,
        });
        if missing.contains(&chunk.id) {
            client.upload_chunk(ns, chunk.id, envelope).await.unwrap();
        }
    }
    refs
}

/// Downloads and decrypts an entry: its metadata (kind checked) and its contents.
async fn read(
    client: &Client,
    ns: NamespaceId,
    keys: &NamespaceKeys,
    state: EntryState,
) -> (EntryMetadata, Vec<u8>) {
    let entry = state.into_entry(ns);
    let metadata = EntryMetadata::decrypt_for_entry(keys, &entry).unwrap();
    let mut data = Vec::new();
    for chunk in &entry.current.chunks {
        let envelope = client.download_chunk(ns, chunk.id).await.unwrap();
        data.extend_from_slice(&decrypt_chunk(keys, chunk.id, &envelope).unwrap());
    }
    (metadata, data)
}

#[tokio::test]
async fn two_devices_share_a_file_through_the_server() {
    let server = TestServer::start().await;
    let code = server.invite("bob").await;

    // Device 1 signs up with the invite.
    let laptop = server.client();
    let invite = laptop.invite(&code).await.unwrap();
    let account = create_account(
        invite.user_id,
        invite.namespace_id,
        "correct horse",
        Argon2Params::MINIMUM,
    )
    .unwrap();
    let session = laptop
        .signup(&SignupRequest {
            invite_code: code,
            bundle: account.bundle.encode(),
            password_auth_key: *account.password_auth_key.as_bytes(),
            recovery_auth_key: *account.recovery_auth_key.as_bytes(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    let laptop = laptop.with_token(session.device_token);
    let ns = invite.namespace_id;
    let master = account
        .bundle
        .unlock_with_recovery_key(&account.recovery_key)
        .unwrap();
    let laptop_keys = account.bundle.namespace_key(&master, ns).unwrap().subkeys();

    // Device 1 stores a multi-chunk file.
    let contents = pseudo_random(12 * 1024 * 1024 + 777, 11);
    let refs = upload(&laptop, ns, &laptop_keys, &contents).await;
    assert!(refs.len() > 1);
    let entry_id = EntryId::random();
    let name = "Quarterly Report.pdf";
    let metadata = EntryMetadata::file(
        name,
        contents.len() as u64,
        1_800_000_000_000_000_000,
        false,
    );
    let create = Op::Create {
        entry_id,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: name_tag(&laptop_keys, EntryId::ROOT, name),
        encrypted_metadata: metadata.encrypt(&laptop_keys, entry_id, 1).unwrap(),
        chunks: refs,
    };
    assert_eq!(
        laptop.commit(ns, vec![create]).await.unwrap(),
        vec![OpResult::Ok { rev: 1, seq: 1 }]
    );

    // Device 2 signs in with only the username and password.
    let desktop = server.client();
    let pre = desktop.prelogin("bob").await.unwrap();
    let params = Argon2Params {
        memory_kib: pre.memory_kib,
        iterations: pre.iterations,
        parallelism: pre.parallelism,
    };
    let password_keys = PasswordKeys::derive("correct horse", &pre.salt, params).unwrap();
    let login = desktop
        .login(&LoginRequest {
            username: "bob".into(),
            password_auth_key: *password_keys.auth_key().as_bytes(),
            device_name: "desktop".into(),
        })
        .await
        .unwrap();
    let desktop = desktop.with_token(login.device_token);
    let bundle = KeyBundle::decode(&login.bundle).unwrap();
    let desktop_master = bundle.unlock_with_password(&password_keys).unwrap();
    let desktop_keys = bundle.namespace_key(&desktop_master, ns).unwrap().subkeys();

    // It pulls and decrypts the file.
    let feed = desktop.changes(ns, 0, None).await.unwrap();
    assert_eq!(feed.entries.len(), 1);
    let cursor = feed.cursor;
    let (read_meta, read_data) = read(
        &desktop,
        ns,
        &desktop_keys,
        feed.entries.into_iter().next().unwrap(),
    )
    .await;
    assert_eq!(read_meta, metadata);
    assert!(read_data == contents, "file differs after the round trip");

    // It waits for changes; the laptop edits the file; the desktop wakes and pulls.
    let waiting = tokio::spawn({
        let desktop = desktop.clone();
        async move {
            desktop
                .wait(BTreeMap::from([(ns, cursor)]), Some(30))
                .await
                .unwrap()
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let edited = pseudo_random(3 * 1024 * 1024, 12);
    let refs = upload(&laptop, ns, &laptop_keys, &edited).await;
    let edited_meta =
        EntryMetadata::file(name, edited.len() as u64, 1_800_000_100_000_000_000, false);
    let update = Op::Update {
        entry_id,
        base_rev: 1,
        kind: EntryKind::File,
        encrypted_metadata: edited_meta.encrypt(&laptop_keys, entry_id, 2).unwrap(),
        chunks: refs,
    };
    assert!(matches!(
        laptop.commit(ns, vec![update]).await.unwrap()[0],
        OpResult::Ok { rev: 2, .. }
    ));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap(),
        vec![ns]
    );
    let feed = desktop.changes(ns, cursor, None).await.unwrap();
    let (_, data) = read(&desktop, ns, &desktop_keys, feed.entries[0].clone()).await;
    assert!(data == edited);

    // Both edit revision 2 at once: one wins; the other keeps its version as a copy.
    let laptop_meta = EntryMetadata::file(name, 5, 1, false);
    let desktop_meta = EntryMetadata::file(name, 6, 2, false);
    let edit = |keys: &NamespaceKeys, meta: &EntryMetadata| Op::Update {
        entry_id,
        base_rev: 2,
        kind: EntryKind::File,
        encrypted_metadata: meta.encrypt(keys, entry_id, 3).unwrap(),
        chunks: vec![],
    };
    let first = laptop
        .commit(ns, vec![edit(&laptop_keys, &laptop_meta)])
        .await
        .unwrap();
    assert!(matches!(first[0], OpResult::Ok { rev: 3, .. }));
    let second = desktop
        .commit(ns, vec![edit(&desktop_keys, &desktop_meta)])
        .await
        .unwrap();
    let OpResult::Conflict {
        code: ConflictCode::Stale,
        current: Some(winner),
    } = &second[0]
    else {
        panic!("expected a stale conflict, got {second:?}");
    };
    let winner_meta =
        EntryMetadata::decrypt_for_entry(&desktop_keys, &winner.clone().into_entry(ns)).unwrap();
    assert_eq!(winner_meta, laptop_meta, "the loser can see what won");
    let copy_name = "Quarterly Report (desktop's conflicted copy).pdf";
    let copy_id = EntryId::random();
    let copy = Op::Create {
        entry_id: copy_id,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: name_tag(&desktop_keys, EntryId::ROOT, copy_name),
        encrypted_metadata: EntryMetadata::file(copy_name, 6, 2, false)
            .encrypt(&desktop_keys, copy_id, 1)
            .unwrap(),
        chunks: vec![],
    };
    assert!(matches!(
        desktop.commit(ns, vec![copy]).await.unwrap()[0],
        OpResult::Ok { .. }
    ));

    // The laptop revokes the desktop, which is signed out at once.
    laptop.revoke_device(login.device_id).await.unwrap();
    assert_eq!(
        desktop.changes(ns, 0, None).await.unwrap_err().status(),
        Some(401)
    );
    assert_eq!(laptop.changes(ns, 0, None).await.unwrap().entries.len(), 2);
}
