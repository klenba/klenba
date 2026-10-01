//! Commits and the revision feed, without chunk bytes (the `namespace-sync` spec).

use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag};
use klenba_protocol::limits::MAX_ENCRYPTED_METADATA;
use klenba_protocol::*;

use crate::{Backend, status};

pub async fn revisions_come_in_pages_of_a_thousand<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let ns = bob.namespace_id;
    for batch in 0..3u32 {
        let ops = (0..if batch < 2 { 1000 } else { 500 })
            .map(|i: u32| {
                let mut name = [0u8; 32];
                name[..4].copy_from_slice(&(batch * 1000 + i).to_be_bytes());
                Op::Create {
                    entry_id: EntryId::random(),
                    parent_id: EntryId::ROOT,
                    kind: EntryKind::Dir,
                    name_tag: NameTag::from_bytes(name),
                    encrypted_metadata: vec![1],
                    chunks: vec![],
                }
            })
            .collect();
        bob.client.commit(ns, ops).await.unwrap();
    }
    let mut pages = Vec::new();
    let mut since = 0;
    loop {
        let page = bob.client.revisions(ns, since, None).await.unwrap();
        pages.push((page.revisions.len(), page.more));
        since = page.cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(pages, vec![(1000, true), (1000, true), (500, false)]);
}

pub async fn commit_limits<B: Backend>(server: B) {
    let bob = server.signup("bob", "pw").await;
    let too_many: Vec<Op> = (0..1001)
        .map(|_| Op::Delete {
            entry_id: EntryId::random(),
            base_rev: 1,
        })
        .collect();
    assert_eq!(
        status(
            &bob.client
                .commit(bob.namespace_id, too_many)
                .await
                .unwrap_err()
        ),
        400
    );
    let mut big = Op::Create {
        entry_id: EntryId::random(),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([1; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: vec![],
    };
    if let Op::Create {
        encrypted_metadata, ..
    } = &mut big
    {
        *encrypted_metadata = vec![0; MAX_ENCRYPTED_METADATA + 1];
    }
    assert_eq!(
        status(
            &bob.client
                .commit(bob.namespace_id, vec![big])
                .await
                .unwrap_err()
        ),
        400
    );
}
