//! What every blob store must do, run against each one.

use std::time::{SystemTime, UNIX_EPOCH};

use klenba_core::{ChunkId, NamespaceId};

use super::{BlobName, BlobStore};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

fn ids(n: u8) -> (NamespaceId, ChunkId) {
    (
        NamespaceId::from_bytes([n; 16]),
        ChunkId::from_bytes([n; 32]),
    )
}

/// Runs every case against `store`, which must start empty.
pub(crate) async fn run<B: BlobStore>(store: B) {
    round_trip(&store).await;
    names_are_unique(&store).await;
    missing(&store).await;
    listing(&store).await;
}

async fn round_trip<B: BlobStore>(store: &B) {
    let (ns, id) = ids(1);
    let name = store
        .put(ns, id, b"envelope".to_vec().into())
        .await
        .unwrap();
    assert!(matches!(name, BlobName::Suffix(_)), "new writes are named");
    assert_eq!(
        store.get(ns, id, &name).await.unwrap(),
        Some(b"envelope".to_vec())
    );
    let other = BlobName::random().unwrap();
    assert_eq!(store.get(ns, id, &other).await.unwrap(), None);
    store.delete(ns, id, &name).await.unwrap();
    assert_eq!(store.get(ns, id, &name).await.unwrap(), None);
}

async fn names_are_unique<B: BlobStore>(store: &B) {
    let (ns, id) = ids(2);
    let first = store.put(ns, id, b"one".to_vec().into()).await.unwrap();
    let second = store.put(ns, id, b"two".to_vec().into()).await.unwrap();
    assert_ne!(first, second, "two writes of one chunk never share a name");
    store.delete(ns, id, &first).await.unwrap();
    assert_eq!(
        store.get(ns, id, &second).await.unwrap(),
        Some(b"two".to_vec()),
        "deleting one leaves the other"
    );
    store.delete(ns, id, &second).await.unwrap();
}

async fn missing<B: BlobStore>(store: &B) {
    let (ns, id) = ids(3);
    let name = BlobName::random().unwrap();
    assert_eq!(store.get(ns, id, &name).await.unwrap(), None);
    store.delete(ns, id, &name).await.unwrap();
}

async fn listing<B: BlobStore>(store: &B) {
    let (a_ns, a) = ids(4);
    let (b_ns, b) = ids(5);
    assert!(
        store.list(a_ns).await.unwrap().is_empty(),
        "nothing stored there yet"
    );
    let before = now();
    let a_name = store.put(a_ns, a, vec![4; 100].into()).await.unwrap();
    let b_name = store.put(b_ns, b, vec![5; 100].into()).await.unwrap();
    let a_other = store.put(a_ns, b, vec![6; 100].into()).await.unwrap();
    let after = now();
    // Each namespace's bytes are listed apart.
    let mut listed = store.list(a_ns).await.unwrap();
    listed.sort_by_key(|s| s.id);
    assert_eq!(
        listed
            .iter()
            .map(|s| (s.namespace, s.id, s.name.clone()))
            .collect::<Vec<_>>(),
        vec![(a_ns, a, a_name.clone()), (a_ns, b, a_other.clone())]
    );
    assert_eq!(
        store
            .list(b_ns)
            .await
            .unwrap()
            .iter()
            .map(|s| (s.namespace, s.id, s.name.clone()))
            .collect::<Vec<_>>(),
        vec![(b_ns, b, b_name.clone())]
    );
    for s in &listed {
        assert!(
            (before - 2..=after + 2).contains(&s.stored_at),
            "stored at {} not between {before} and {after}",
            s.stored_at
        );
    }
    store.delete(a_ns, a, &a_name).await.unwrap();
    store.delete(a_ns, b, &a_other).await.unwrap();
    store.delete(b_ns, b, &b_name).await.unwrap();
    assert!(store.list(a_ns).await.unwrap().is_empty());
    assert!(store.list(b_ns).await.unwrap().is_empty());
}
