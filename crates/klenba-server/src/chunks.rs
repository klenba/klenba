//! Chunk upload, download and cleanup. Which chunks exist is decided in the database;
//! the blob store only holds bytes. Chunk files become visible, and are removed, only
//! under the namespace write lock, so they can never race a commit.

use klenba_core::envelope;
use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::ErrorCode;
use klenba_protocol::limits::MAX_CHUNK_BODY;

use crate::blob::BlobStore;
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

    // The slow part, outside the lock.
    let size = body.len() as u64;
    let temp = blobs.write_temp(body).await?;

    let mut tx = store.begin_write(Some(namespace)).await?;
    if !tx.chunk_sizes(namespace, &[id]).await?.is_empty() {
        return Ok(()); // Another upload of the same chunk won the race.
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
    blobs.install(temp, namespace, id).await?;
    tx.insert_chunk(namespace, id, size, now).await?;
    tx.add_usage(namespace, size as i64).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn download<S: Store, B: BlobStore>(
    store: &S,
    blobs: &B,
    user: &UserRow,
    namespace: NamespaceId,
    id: ChunkId,
) -> ApiResult<Vec<u8>> {
    {
        let mut tx = store.begin_read().await?;
        require_mounted(&mut tx, user, namespace).await?;
        if tx.chunk_sizes(namespace, &[id]).await?.is_empty() {
            return Err(ApiError::not_found());
        }
    }
    blobs.get(namespace, id).await?.ok_or_else(|| {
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
        let mut tx = store.begin_write(Some(namespace)).await?;
        let stale = tx
            .unreferenced_chunks(namespace, now - UNCOMMITTED_TTL_SECS)
            .await?;
        if stale.is_empty() {
            continue;
        }
        let mut freed = 0i64;
        for (id, size) in &stale {
            tx.delete_chunk(namespace, *id).await?;
            freed += *size as i64;
        }
        tx.add_usage(namespace, -freed).await?;
        tx.commit().await?;
        // Still holding the write lock (contract 2): no upload can re-add these chunks
        // before their files are gone.
        for (id, _) in &stale {
            blobs.delete(namespace, *id).await?;
        }
        removed += stale.len();
        drop(tx);
    }
    Ok(removed)
}
