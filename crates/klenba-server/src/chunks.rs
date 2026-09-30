//! Chunk upload, download and cleanup. Which chunks exist, and under which names, is
//! decided in the database; the blob store only holds bytes. Every write has its own
//! name, so bytes are stored and removed without the namespace write lock, and a chunk
//! row never points at bytes another write could replace.

use klenba_core::envelope;
use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::ErrorCode;
use klenba_protocol::limits::MAX_CHUNK_BODY;

use crate::blob::{BlobName, BlobStore};
use crate::error::{ApiError, ApiResult};
use crate::store::{Store, StoreTx, UserRow};
use crate::sync::require_mounted;

/// Chunks nothing references are removed this long after upload.
pub const UNCOMMITTED_TTL_SECS: i64 = 24 * 60 * 60;

pub async fn missing<S: Store>(
    store: &S,
    user: &UserRow,
    namespace: NamespaceId,
    ids: &[ChunkId],
) -> ApiResult<Vec<ChunkId>> {
    let mut tx = store.begin_read().await?;
    require_mounted(&mut tx, user, namespace).await?;
    let stored = tx.chunk_sizes(namespace, ids).await?;
    let mut missing: Vec<ChunkId> = ids
        .iter()
        .filter(|id| !stored.contains_key(id))
        .copied()
        .collect();
    missing.dedup();
    Ok(missing)
}

pub async fn upload<S: Store, B: BlobStore>(
    store: &S,
    blobs: &B,
    user: &UserRow,
    namespace: NamespaceId,
    id: ChunkId,
    body: Vec<u8>,
    now: i64,
) -> ApiResult<()> {
    if body.len() > MAX_CHUNK_BODY {
        return Err(ApiError::new(ErrorCode::TooLarge, "chunk body too large"));
    }
    envelope::parse_header(&body)
        .map_err(|e| ApiError::malformed(format!("not a chunk envelope: {e}")))?;
    {
        let mut tx = store.begin_read().await?;
        require_mounted(&mut tx, user, namespace).await?;
        if !tx.chunk_sizes(namespace, &[id]).await?.is_empty() {
            return Ok(()); // Write-once: already stored.
        }
    }

    // The slow part, with no lock held: the name is this write's alone.
    let size = body.len() as u64;
    let name = blobs.put(namespace, id, body).await?;

    let recorded = async {
        let mut tx = store.begin_write(Some(namespace)).await?;
        if !tx.chunk_sizes(namespace, &[id]).await?.is_empty() {
            return Ok(false); // Another upload of the same chunk won the race.
        }
        let owner = tx
            .namespace_owner(namespace)
            .await?
            .ok_or_else(ApiError::not_found)?;
        let quota = tx.user(owner).await?.and_then(|u| u.quota_bytes);
        if let Some(quota) = quota
            && tx.user_usage(owner).await? + size > quota
        {
            return Err(ApiError::new(
                ErrorCode::OverQuota,
                "this upload would exceed the storage quota",
            ));
        }
        tx.insert_chunk(namespace, id, size, now, &name).await?;
        tx.add_usage(namespace, size as i64).await?;
        tx.commit().await?;
        Ok(true)
    }
    .await;
    match recorded {
        Ok(true) => Ok(()),
        Ok(false) => {
            discard(blobs, namespace, id, &name).await;
            Ok(())
        }
        Err(e) => {
            discard(blobs, namespace, id, &name).await;
            Err(e)
        }
    }
}

/// Deletes bytes nothing records. A failure is only logged: the daily sweep removes them.
async fn discard<B: BlobStore>(blobs: &B, namespace: NamespaceId, id: ChunkId, name: &BlobName) {
    if let Err(e) = blobs.delete(namespace, id, name).await {
        tracing::warn!("could not remove chunk {id}'s unrecorded bytes ({e}); the sweep will");
    }
}

pub async fn download<S: Store, B: BlobStore>(
    store: &S,
    blobs: &B,
    user: &UserRow,
    namespace: NamespaceId,
    id: ChunkId,
) -> ApiResult<Vec<u8>> {
    let name = {
        let mut tx = store.begin_read().await?;
        require_mounted(&mut tx, user, namespace).await?;
        tx.chunk_name(namespace, id)
            .await?
            .ok_or_else(ApiError::not_found)?
    };
    blobs.get(namespace, id, &name).await?.ok_or_else(|| {
        tracing::error!("chunk {id} in namespace {namespace} has a row but no bytes");
        ApiError::internal()
    })
}

/// Removes chunks that no committed revision references and that were stored more than
/// a day before `now`. Returns how many were removed.
pub async fn cleanup<S: Store, B: BlobStore>(store: &S, blobs: &B, now: i64) -> ApiResult<usize> {
    let namespaces = store.begin_read().await?.namespaces().await?;
    let mut removed = 0;
    for namespace in namespaces {
        let stale = {
            let mut tx = store.begin_write(Some(namespace)).await?;
            let stale = tx
                .unreferenced_chunks(namespace, now - UNCOMMITTED_TTL_SECS)
                .await?;
            if stale.is_empty() {
                continue;
            }
            let mut freed = 0i64;
            for (id, size, _) in &stale {
                tx.delete_chunk(namespace, *id).await?;
                freed += *size as i64;
            }
            tx.add_usage(namespace, -freed).await?;
            tx.commit().await?;
            stale
        };
        // Without the lock: a new upload of the same chunk writes under a new name, so
        // these bytes can never be the ones a row points at again.
        for (id, _, name) in &stale {
            discard(blobs, namespace, *id, name).await;
        }
        removed += stale.len();
    }
    Ok(removed)
}

/// Bytes are leftovers when no chunk records them and they are this old.
pub const LEFTOVER_AGE_SECS: i64 = 24 * 60 * 60;

/// Removes bytes that no chunk records and that were stored more than a day before `now`
/// (an upload interrupted between storing and recording, or a removal that failed), and
/// the remains of interrupted writes. Returns how many.
pub async fn sweep<S: Store, B: BlobStore>(store: &S, blobs: &B, now: i64) -> ApiResult<usize> {
    let cutoff = now - LEFTOVER_AGE_SECS;
    let mut removed = blobs.remove_interrupted(cutoff).await?;
    for blob in blobs.list().await? {
        if blob.stored_at >= cutoff {
            continue;
        }
        let recorded = store
            .begin_read()
            .await?
            .chunk_name(blob.namespace, blob.id)
            .await?;
        if recorded.as_ref() != Some(&blob.name) {
            blobs.delete(blob.namespace, blob.id, &blob.name).await?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use klenba_core::envelope::{ALG_XCHACHA20_POLY1305, OVERHEAD, VERSION_1};
    use klenba_core::metadata::EntryKind;
    use klenba_core::{EntryId, NameTag};
    use klenba_protocol::{ChunkRef, DeviceId, Op, OpResult};

    use super::*;
    use crate::blob::{Blobs, DiskBlobStore, S3BlobStore};
    use crate::notify::LocalNotifier;
    use crate::store::SqliteStore;
    use crate::store::conformance::user_with_namespace;
    use crate::store::sqlite::tests::temp_store;
    use crate::testing::TestBucket;

    fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    /// Bytes that pass for an envelope: the server only reads the header.
    fn body(n: u8) -> Vec<u8> {
        let mut bytes = vec![VERSION_1, ALG_XCHACHA20_POLY1305];
        bytes.resize(OVERHEAD + 10, n);
        bytes
    }

    fn chunk(n: u8) -> ChunkId {
        ChunkId::from_bytes([n; 32])
    }

    struct World {
        store: SqliteStore,
        blobs: Blobs,
        user: UserRow,
        ns: NamespaceId,
        _dir: tempfile::TempDir,
        bucket: Option<TestBucket>,
    }

    async fn world(on_bucket: bool) -> World {
        let (store, dir) = temp_store().await;
        let (user_id, ns) = user_with_namespace(&store, 1).await;
        let user = store
            .begin_read()
            .await
            .unwrap()
            .user(user_id)
            .await
            .unwrap()
            .unwrap();
        let (blobs, bucket) = if on_bucket {
            let bucket = TestBucket::start().await;
            let s3 = S3BlobStore::new(&bucket.settings()).unwrap();
            (Blobs::S3(s3), Some(bucket))
        } else {
            (
                Blobs::Disk(DiskBlobStore::new(dir.path().join("chunks"))),
                None,
            )
        };
        World {
            store,
            blobs,
            user,
            ns,
            _dir: dir,
            bucket,
        }
    }

    impl World {
        async fn upload(&self, n: u8) -> ApiResult<()> {
            upload(
                &self.store,
                &self.blobs,
                &self.user,
                self.ns,
                chunk(n),
                body(n),
                now(),
            )
            .await
        }

        async fn stored(&self) -> Vec<ChunkId> {
            let mut ids: Vec<ChunkId> = self
                .blobs
                .list()
                .await
                .unwrap()
                .iter()
                .map(|b| b.id)
                .collect();
            ids.sort();
            ids
        }
    }

    /// Runs `case` over the disk store and over a bucket.
    macro_rules! both_stores {
        ($($case:ident),* $(,)?) => {$(
            mod $case {
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn disk() {
                    super::$case(super::world(false).await).await;
                }
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn bucket() {
                    super::$case(super::world(true).await).await;
                }
            }
        )*};
    }

    both_stores!(
        upload_and_download,
        two_uploads_of_one_chunk,
        over_quota_leaves_nothing,
        cleanup_removes_the_bytes,
        leftovers_are_swept_and_recorded_bytes_never,
    );

    async fn upload_and_download(w: World) {
        w.upload(1).await.unwrap();
        assert!(
            missing(&w.store, &w.user, w.ns, &[chunk(1)])
                .await
                .unwrap()
                .is_empty(),
            "not reported missing"
        );
        let back = download(&w.store, &w.blobs, &w.user, w.ns, chunk(1))
            .await
            .unwrap();
        assert_eq!(back, body(1), "byte for byte");
        assert!(
            download(&w.store, &w.blobs, &w.user, w.ns, chunk(2))
                .await
                .is_err()
        );
    }

    async fn two_uploads_of_one_chunk(w: World) {
        let w = std::sync::Arc::new(w);
        let racers: Vec<_> = (0..4)
            .map(|_| {
                let w = w.clone();
                tokio::spawn(async move { w.upload(3).await })
            })
            .collect();
        for racer in racers {
            racer.await.unwrap().unwrap();
        }
        assert_eq!(w.stored().await, vec![chunk(3)], "one copy of the bytes");
        assert_eq!(
            download(&w.store, &w.blobs, &w.user, w.ns, chunk(3))
                .await
                .unwrap(),
            body(3)
        );
    }

    async fn over_quota_leaves_nothing(w: World) {
        let mut tx = w.store.begin_write(None).await.unwrap();
        tx.set_quota(&w.user.username, Some(5)).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert!(w.upload(4).await.is_err());
        assert!(w.stored().await.is_empty(), "its bytes removed");
        assert_eq!(
            missing(&w.store, &w.user, w.ns, &[chunk(4)]).await.unwrap(),
            vec![chunk(4)]
        );
    }

    async fn cleanup_removes_the_bytes(w: World) {
        w.upload(5).await.unwrap();
        assert_eq!(
            cleanup(&w.store, &w.blobs, now()).await.unwrap(),
            0,
            "too recent"
        );
        let later = now() + UNCOMMITTED_TTL_SECS + 60;
        assert_eq!(cleanup(&w.store, &w.blobs, later).await.unwrap(), 1);
        assert!(w.stored().await.is_empty());
    }

    async fn leftovers_are_swept_and_recorded_bytes_never(w: World) {
        // A recorded chunk, and bytes an interrupted upload stored but never recorded.
        w.upload(6).await.unwrap();
        let leftover = w.blobs.put(w.ns, chunk(7), body(7)).await.unwrap();
        assert_eq!(
            sweep(&w.store, &w.blobs, now()).await.unwrap(),
            0,
            "too young"
        );
        assert_eq!(w.stored().await, vec![chunk(6), chunk(7)]);
        let later = now() + LEFTOVER_AGE_SECS + 60;
        assert_eq!(sweep(&w.store, &w.blobs, later).await.unwrap(), 1);
        assert_eq!(
            w.stored().await,
            vec![chunk(6)],
            "the recorded chunk's bytes stay"
        );
        assert!(
            w.blobs
                .get(w.ns, chunk(7), &leftover)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            download(&w.store, &w.blobs, &w.user, w.ns, chunk(6))
                .await
                .unwrap(),
            body(6)
        );
    }

    #[tokio::test]
    async fn an_unreachable_bucket() {
        let mut w = world(true).await;
        w.upload(8).await.unwrap();
        w.bucket.as_mut().unwrap().stop();
        assert!(w.upload(9).await.is_err());
        assert_eq!(
            missing(&w.store, &w.user, w.ns, &[chunk(9)]).await.unwrap(),
            vec![chunk(9)],
            "nothing recorded"
        );
        // A commit referencing a chunk already stored never touches the bucket.
        let op = Op::Create {
            entry_id: EntryId::random(),
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: NameTag::from_bytes([1; 32]),
            encrypted_metadata: vec![1],
            chunks: vec![ChunkRef {
                id: chunk(8),
                len: body(8).len() as u32,
            }],
        };
        let results = crate::sync::commit(
            &w.store,
            &LocalNotifier::default(),
            &w.user,
            DeviceId::from_bytes([1; 16]),
            w.ns,
            &[op],
            now(),
        )
        .await
        .unwrap();
        assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
    }
}
