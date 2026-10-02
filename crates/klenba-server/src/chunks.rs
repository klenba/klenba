//! Moving chunk bytes in and out, and keeping every namespace tidy. An upload stores the
//! bytes, then has the namespace record them against the owner's quota; a download asks
//! the namespace where the bytes are. Bytes are stored and read here, outside every lock,
//! under names no other write uses; the namespace decides which chunks exist.

use bytes::Bytes;
use klenba_core::envelope;
use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::ErrorCode;
use klenba_protocol::limits::MAX_CHUNK_BODY;

use crate::accounts;
use crate::blob::BlobStore;
use crate::error::{ApiError, ApiResult};
use crate::http::AppState;
use crate::namespace::{QuotaLimit, RecordOutcome, discard};

/// Stores a chunk's bytes and records them in `namespace`. Storing a chunk that is
/// already stored changes nothing.
pub async fn upload(
    state: &AppState,
    namespace: NamespaceId,
    id: ChunkId,
    body: Bytes,
    now: i64,
) -> ApiResult<()> {
    if body.len() > MAX_CHUNK_BODY {
        return Err(ApiError::new(ErrorCode::TooLarge, "chunk body too large"));
    }
    envelope::parse_header(&body)
        .map_err(|e| ApiError::malformed(format!("not a chunk envelope: {e}")))?;
    let ns = state.namespace(namespace);
    if ns.missing(&[id]).await?.is_empty() {
        return Ok(()); // Write-once: already stored.
    }

    let size = body.len() as u64;
    let quota = quota_for(state, namespace).await?;
    if ns.would_exceed(size, quota).await? {
        return Err(over_quota());
    }

    // The slow part, with no lock held: the name is this write's alone.
    let name = state.blobs.put(namespace, id, body).await?;
    let recorded = ns.record_chunk(id, size, &name, now, quota).await;
    match recorded {
        Ok(RecordOutcome::Recorded) => Ok(()),
        Ok(RecordOutcome::AlreadyStored) => {
            // Another upload of the same chunk won the race.
            discard(&state.blobs, namespace, id, &name).await;
            Ok(())
        }
        Ok(RecordOutcome::OverQuota) => {
            discard(&state.blobs, namespace, id, &name).await;
            Err(over_quota())
        }
        Err(e) => {
            discard(&state.blobs, namespace, id, &name).await;
            Err(e)
        }
    }
}

fn over_quota() -> ApiError {
    ApiError::new(
        ErrorCode::OverQuota,
        "this upload would exceed the storage quota",
    )
}

/// The quota an upload to `namespace` counts against: its owner's, with the usage of the
/// owner's other namespaces. None when the owner has no quota.
async fn quota_for(state: &AppState, namespace: NamespaceId) -> ApiResult<Option<QuotaLimit>> {
    let Some(owner) = accounts::namespace_quota(&state.store, namespace).await? else {
        return Ok(None);
    };
    let mut used_elsewhere = 0;
    for other in owner.other_namespaces {
        used_elsewhere = u64::saturating_add(used_elsewhere, state.namespace(other).usage().await?);
    }
    Ok(Some(QuotaLimit {
        quota: owner.quota,
        used_elsewhere,
    }))
}

/// A stored chunk's bytes.
pub async fn download(state: &AppState, namespace: NamespaceId, id: ChunkId) -> ApiResult<Vec<u8>> {
    let name = state
        .namespace(namespace)
        .chunk_name(id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    state.blobs.get(namespace, id, &name).await?.ok_or_else(|| {
        tracing::error!("chunk {id} in namespace {namespace} has a row but no bytes");
        ApiError::internal()
    })
}

/// Removes, in every namespace, the chunks no committed revision references that were
/// stored more than a day before `now`. Returns how many.
pub async fn cleanup(state: &AppState, now: i64) -> ApiResult<usize> {
    let mut removed = 0;
    for namespace in accounts::namespaces(&state.store).await? {
        removed += state.namespace(namespace).cleanup(now).await?;
    }
    Ok(removed)
}

/// Removes, in every namespace, the bytes no chunk records that were stored more than a
/// day before `now`, and the remains of interrupted writes. Returns how many.
pub async fn sweep(state: &AppState, now: i64) -> ApiResult<usize> {
    let mut removed = state
        .blobs
        .remove_interrupted(now - crate::namespace::LEFTOVER_AGE_SECS)
        .await?;
    for namespace in accounts::namespaces(&state.store).await? {
        removed += state.namespace(namespace).sweep(now).await?;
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
    use crate::namespace::{LEFTOVER_AGE_SECS, UNCOMMITTED_TTL_SECS};
    use crate::store::sqlite::tests::temp_store;
    use crate::testing::TestBucket;
    use klenba_rules::conformance::user_with_namespace;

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
        state: AppState,
        username: String,
        ns: NamespaceId,
        _dir: tempfile::TempDir,
        bucket: Option<TestBucket>,
    }

    async fn world(on_bucket: bool) -> World {
        let (store, dir) = temp_store().await;
        let (_, ns) = user_with_namespace(&store, 1).await;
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
            state: AppState::for_tests(store, blobs),
            username: "user1".into(),
            ns,
            _dir: dir,
            bucket,
        }
    }

    impl World {
        async fn upload(&self, n: u8) -> ApiResult<()> {
            upload(&self.state, self.ns, chunk(n), body(n).into(), now()).await
        }

        async fn download(&self, n: u8) -> ApiResult<Vec<u8>> {
            download(&self.state, self.ns, chunk(n)).await
        }

        async fn missing(&self, n: u8) -> Vec<ChunkId> {
            self.state
                .namespace(self.ns)
                .missing(&[chunk(n)])
                .await
                .unwrap()
        }

        async fn stored(&self) -> Vec<ChunkId> {
            let mut ids: Vec<ChunkId> = self
                .state
                .blobs
                .list(self.ns)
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
        assert!(w.missing(1).await.is_empty(), "not reported missing");
        assert_eq!(w.download(1).await.unwrap(), body(1), "byte for byte");
        assert!(w.download(2).await.is_err());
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
        assert_eq!(w.download(3).await.unwrap(), body(3));
        assert_eq!(
            w.state.namespace(w.ns).usage().await.unwrap(),
            body(3).len() as u64,
            "counted once"
        );
    }

    async fn over_quota_leaves_nothing(w: World) {
        crate::admin::set_quota(&w.state.store, &w.username, Some(5))
            .await
            .unwrap();
        let err = w.upload(4).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::OverQuota);
        assert!(w.stored().await.is_empty(), "its bytes removed");
        assert_eq!(w.missing(4).await, vec![chunk(4)]);
    }

    async fn cleanup_removes_the_bytes(w: World) {
        w.upload(5).await.unwrap();
        assert_eq!(cleanup(&w.state, now()).await.unwrap(), 0, "too recent");
        let later = now() + UNCOMMITTED_TTL_SECS + 60;
        assert_eq!(cleanup(&w.state, later).await.unwrap(), 1);
        assert!(w.stored().await.is_empty());
    }

    async fn leftovers_are_swept_and_recorded_bytes_never(w: World) {
        // A recorded chunk, and bytes an interrupted upload stored but never recorded.
        w.upload(6).await.unwrap();
        let leftover = w
            .state
            .blobs
            .put(w.ns, chunk(7), body(7).into())
            .await
            .unwrap();
        assert_eq!(sweep(&w.state, now()).await.unwrap(), 0, "too young");
        assert_eq!(w.stored().await, vec![chunk(6), chunk(7)]);
        let later = now() + LEFTOVER_AGE_SECS + 60;
        assert_eq!(sweep(&w.state, later).await.unwrap(), 1);
        assert_eq!(
            w.stored().await,
            vec![chunk(6)],
            "the recorded chunk's bytes stay"
        );
        assert!(
            w.state
                .blobs
                .get(w.ns, chunk(7), &leftover)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(w.download(6).await.unwrap(), body(6));
    }

    #[tokio::test]
    async fn housekeeping_covers_every_namespace() {
        let (store, dir) = temp_store().await;
        let (_, a) = user_with_namespace(&store, 1).await;
        let (_, b) = user_with_namespace(&store, 2).await;
        let blobs = Blobs::Disk(DiskBlobStore::new(dir.path().join("chunks")));
        let state = AppState::for_tests(store, blobs);
        for ns in [a, b] {
            // One chunk committed, one never, and bytes an interrupted upload left.
            upload(&state, ns, chunk(1), body(1).into(), now())
                .await
                .unwrap();
            upload(&state, ns, chunk(2), body(2).into(), now())
                .await
                .unwrap();
            state.blobs.put(ns, chunk(3), body(3).into()).await.unwrap();
            let op = Op::Create {
                entry_id: EntryId::random(),
                parent_id: EntryId::ROOT,
                kind: EntryKind::File,
                name_tag: NameTag::from_bytes([1; 32]),
                encrypted_metadata: vec![1],
                chunks: vec![ChunkRef {
                    id: chunk(1),
                    len: body(1).len() as u32,
                }],
            };
            let results = state
                .namespace(ns)
                .commit(DeviceId::from_bytes([1; 16]), &[op], now())
                .await
                .unwrap();
            assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
        }

        let later = now() + UNCOMMITTED_TTL_SECS.max(LEFTOVER_AGE_SECS) + 60;
        assert_eq!(cleanup(&state, later).await.unwrap(), 2, "one in each");
        assert_eq!(sweep(&state, later).await.unwrap(), 2, "one in each");
        for ns in [a, b] {
            let listed: Vec<ChunkId> = state
                .blobs
                .list(ns)
                .await
                .unwrap()
                .iter()
                .map(|b| b.id)
                .collect();
            assert_eq!(listed, vec![chunk(1)], "only the committed chunk's bytes");
            assert_eq!(
                state
                    .namespace(ns)
                    .missing(&[chunk(1), chunk(2)])
                    .await
                    .unwrap(),
                vec![chunk(2)]
            );
            assert_eq!(download(&state, ns, chunk(1)).await.unwrap(), body(1));
        }
    }

    /// The quota is checked before the bytes are stored: an upload over it never reaches
    /// the bucket, so with the bucket gone it is still answered as over quota.
    #[tokio::test]
    async fn an_upload_over_quota_never_reaches_the_bucket() {
        let mut w = world(true).await;
        crate::admin::set_quota(&w.state.store, &w.username, Some(5))
            .await
            .unwrap();
        w.bucket.as_mut().unwrap().stop();
        let err = w.upload(4).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::OverQuota);
    }

    #[tokio::test]
    async fn an_unreachable_bucket() {
        let mut w = world(true).await;
        w.upload(8).await.unwrap();
        w.bucket.as_mut().unwrap().stop();
        assert!(w.upload(9).await.is_err());
        assert_eq!(w.missing(9).await, vec![chunk(9)], "nothing recorded");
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
        let results = w
            .state
            .namespace(w.ns)
            .commit(DeviceId::from_bytes([1; 16]), &[op], now())
            .await
            .unwrap();
        assert!(matches!(results[0], OpResult::Ok { .. }), "{results:?}");
    }
}
