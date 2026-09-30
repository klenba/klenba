//! Which chunks the namespace stores, and under which names. The namespace decides
//! which chunks exist; the blob store only holds bytes. Every write of bytes has its own
//! name, so bytes are stored and removed without the namespace's write lock, and a chunk
//! record never points at bytes another write could replace.

use klenba_core::ChunkId;
use klenba_core::NamespaceId;

use super::Namespace;
use crate::blob::{BlobName, BlobStore};
use crate::error::ApiResult;
use crate::notify::Notifier;
use crate::store::{NamespaceStore, NamespaceTx};

/// Chunks nothing references are removed this long after upload.
pub const UNCOMMITTED_TTL_SECS: i64 = 24 * 60 * 60;

/// Bytes are leftovers when no chunk records them and they are this old.
pub const LEFTOVER_AGE_SECS: i64 = 24 * 60 * 60;

/// The storage quota an upload counts against: its owner's, with the usage of the
/// owner's other namespaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaLimit {
    pub quota: u64,
    pub used_elsewhere: u64,
}

/// What recording an uploaded chunk did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// The chunk is now stored under the given name.
    Recorded,
    /// Another upload of the same chunk was recorded first: these bytes are not needed.
    AlreadyStored,
    /// Recording it would take usage above the quota: nothing was recorded.
    OverQuota,
}

impl<S: NamespaceStore, B: BlobStore, N: Notifier> Namespace<S, B, N> {
    /// Those of `ids` that are not stored, each once.
    pub async fn missing(&self, ids: &[ChunkId]) -> ApiResult<Vec<ChunkId>> {
        let stored = self
            .store
            .read_namespace(self.id)
            .await?
            .chunk_sizes(ids)
            .await?;
        let mut missing: Vec<ChunkId> = ids
            .iter()
            .filter(|id| !stored.contains_key(id))
            .copied()
            .collect();
        missing.dedup();
        Ok(missing)
    }

    /// The name a stored chunk's bytes are under, or none if it is not stored.
    pub async fn chunk_name(&self, id: ChunkId) -> ApiResult<Option<BlobName>> {
        Ok(self
            .store
            .read_namespace(self.id)
            .await?
            .chunk_name(id)
            .await?)
    }

    /// Records a chunk whose bytes are stored under `name`, `size` bytes long, unless it
    /// is already recorded or would take usage above `quota`.
    pub async fn record_chunk(
        &self,
        id: ChunkId,
        size: u64,
        name: &BlobName,
        now: i64,
        quota: Option<QuotaLimit>,
    ) -> ApiResult<RecordOutcome> {
        let mut tx = self.store.write_namespace(self.id).await?;
        if !tx.chunk_sizes(&[id]).await?.is_empty() {
            return Ok(RecordOutcome::AlreadyStored);
        }
        if let Some(limit) = quota
            && tx.usage().await? + limit.used_elsewhere + size > limit.quota
        {
            return Ok(RecordOutcome::OverQuota);
        }
        tx.insert_chunk(id, size, now, name).await?;
        tx.add_usage(size as i64).await?;
        tx.commit().await?;
        Ok(RecordOutcome::Recorded)
    }

    /// Removes the chunks no committed revision references that were stored more than a
    /// day before `now`, then their bytes. Returns how many.
    pub async fn cleanup(&self, now: i64) -> ApiResult<usize> {
        let stale = {
            let mut tx = self.store.write_namespace(self.id).await?;
            let stale = tx.unreferenced_chunks(now - UNCOMMITTED_TTL_SECS).await?;
            if stale.is_empty() {
                return Ok(0);
            }
            let mut freed = 0i64;
            for (id, size, _) in &stale {
                tx.delete_chunk(*id).await?;
                freed += *size as i64;
            }
            tx.add_usage(-freed).await?;
            tx.commit().await?;
            stale
        };
        // Without the lock: a new upload of the same chunk writes under a new name, so
        // these bytes can never be the ones a record points at again.
        for (id, _, name) in &stale {
            discard(&self.blobs, self.id, *id, name).await;
        }
        Ok(stale.len())
    }

    /// Removes this namespace's bytes that no chunk records and that were stored more
    /// than a day before `now`: an upload interrupted between storing and recording, or a
    /// removal that failed. Bytes a chunk records are never removed. Returns how many.
    pub async fn sweep(&self, now: i64) -> ApiResult<usize> {
        let cutoff = now - LEFTOVER_AGE_SECS;
        let mut removed = 0;
        for blob in self.blobs.list(self.id).await? {
            if blob.stored_at >= cutoff {
                continue;
            }
            if self.chunk_name(blob.id).await?.as_ref() != Some(&blob.name) {
                self.blobs.delete(self.id, blob.id, &blob.name).await?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Deletes bytes nothing records. A failure is only logged: the daily sweep removes them.
pub(crate) async fn discard<B: BlobStore>(
    blobs: &B,
    namespace: NamespaceId,
    id: ChunkId,
    name: &BlobName,
) {
    if let Err(e) = blobs.delete(namespace, id, name).await {
        tracing::warn!("could not remove chunk {id}'s unrecorded bytes ({e}); the sweep will");
    }
}
