//! Pulling the server's changes into the remote tree.

mod common;

use common::Computer;
use klenba_client::sync::pull::pull;
use klenba_client::sync::state::State;
use klenba_core::EntryId;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming::name_tag;
use klenba_protocol::{Op, OpResult};
use klenba_server::testing::TestServer;

#[tokio::test]
async fn pull_stores_readable_entries_and_never_applies_unreadable_ones() {
    let server = TestServer::start().await;
    let laptop = Computer::new("laptop");
    laptop.sign_up(&server, "bob").await;
    let (session, keys) = laptop.namespace_keys().await;
    let ns = session.config.namespace_id;

    let good = EntryId::random();
    let bad = EntryId::random();
    let meta = EntryMetadata::dir("Photos", 1_000);
    let results = session
        .client
        .commit(
            ns,
            vec![
                Op::Create {
                    entry_id: good,
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::Dir,
                    name_tag: name_tag(&keys, EntryId::ROOT, "Photos"),
                    encrypted_metadata: meta.encrypt(&keys, good, 1).unwrap(),
                    chunks: vec![],
                },
                Op::Create {
                    entry_id: bad,
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::Dir,
                    name_tag: name_tag(&keys, EntryId::ROOT, "Tampered"),
                    encrypted_metadata: vec![0x01; 80],
                    chunks: vec![],
                },
            ],
        )
        .await
        .unwrap();
    assert!(results.iter().all(|r| matches!(r, OpResult::Ok { .. })));

    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("state.db")).await.unwrap();
    let unreadable = pull(&session.client, ns, &keys, &state).await.unwrap();
    assert_eq!(unreadable, vec![bad]);
    let remote = state.remote().await.unwrap();
    assert_eq!(remote.live[&good].node.name, "Photos");
    assert!(remote.unreadable.contains(&bad) && !remote.live.contains_key(&bad));
    assert_eq!(state.cursor().await.unwrap(), 2);

    // Nothing new: the cursor holds, nothing more is stored.
    assert!(
        pull(&session.client, ns, &keys, &state)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(state.cursor().await.unwrap(), 2);

    // A delete arrives as a tombstone.
    let rev = remote.live[&good].rev;
    session
        .client
        .commit(
            ns,
            vec![Op::Delete {
                entry_id: good,
                base_rev: rev,
            }],
        )
        .await
        .unwrap();
    pull(&session.client, ns, &keys, &state).await.unwrap();
    assert!(state.remote().await.unwrap().deleted.contains(&good));
}
