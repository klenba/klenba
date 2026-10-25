//! Which chunks the namespace stores, and under which names. The namespace decides
//! which chunks exist; the blob store only holds bytes. Every write of bytes has its own
//! name, so bytes are stored and removed without the namespace's write lock, and a chunk
//! record never points at bytes another write could replace.

use std::collections::HashSet;

use klenba_core::ChunkId;
use klenba_core::NamespaceId;
use klenba_protocol::limits::MAX_MISSING_IDS;

use super::Namespace;
use crate::blob::{BlobName, BlobStore, StoredBlob};
use crate::error::{ApiError, ApiResult};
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

impl QuotaLimit {
    /// Whether `size` more bytes, on top of the namespace's `usage`, go above the quota.
    pub fn exceeded_by(&self, usage: u64, size: u64) -> bool {
        usage
            .saturating_add(self.used_elsewhere)
            .saturating_add(size)
            > self.quota
    }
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
        if ids.len() > MAX_MISSING_IDS {
            return Err(ApiError::malformed(format!(
                "at most {MAX_MISSING_IDS} IDs per check"
            )));
        }
        let stored = self
            .store
            .read_namespace(self.id)
            .await?
            .chunk_sizes(ids)
            .await?;
        let mut seen = HashSet::new();
        Ok(ids
            .iter()
            .filter(|id| !stored.contains_key(id) && seen.insert(**id))
            .copied()
            .collect())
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

    /// Whether an upload of `size` bytes would go above `quota`: asked before its bytes
    /// are stored, so an upload over quota stores nothing. Recording asks again, as usage
    /// may grow meanwhile.
    pub async fn would_exceed(&self, size: u64, quota: Option<QuotaLimit>) -> ApiResult<bool> {
        let Some(limit) = quota else {
            return Ok(false);
        };
        let usage = self.store.read_namespace(self.id).await?.usage().await?;
        Ok(limit.exceeded_by(usage, size))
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
            && limit.exceeded_by(tx.usage().await?, size)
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
        let stale = self.forget_stale_chunks(now).await?;
        // Without the lock: a new upload of the same chunk writes under a new name, so
        // these bytes can never be the ones a record points at again.
        for (id, name) in &stale {
            discard(&self.blobs, self.id, *id, name).await;
        }
        Ok(stale.len())
    }

    /// [`cleanup`](Self::cleanup)'s database step, in one write transaction: removes the
    /// chunks no committed revision references that were stored more than a day before
    /// `now`, and returns their IDs and the names their bytes are under, to delete next.
    pub async fn forget_stale_chunks(&self, now: i64) -> ApiResult<Vec<(ChunkId, BlobName)>> {
        let mut tx = self.store.write_namespace(self.id).await?;
        let stale = tx.unreferenced_chunks(now - UNCOMMITTED_TTL_SECS).await?;
        if stale.is_empty() {
            return Ok(Vec::new());
        }
        let mut freed = 0i64;
        for (id, size, _) in &stale {
            tx.delete_chunk(*id).await?;
            freed += *size as i64;
        }
        tx.add_usage(-freed).await?;
        tx.commit().await?;
        Ok(stale.into_iter().map(|(id, _, name)| (id, name)).collect())
    }

    /// Removes this namespace's bytes that no chunk records and that were stored more than
    /// a day before `now`: an upload interrupted between storing and recording, or a
    /// removal that failed. Bytes a chunk records are never removed. Returns how many.
    pub async fn sweep(&self, now: i64) -> ApiResult<usize> {
        let leftovers = self
            .unrecorded(self.blobs.list(self.id).await?, now)
            .await?;
        for blob in &leftovers {
            self.blobs.delete(self.id, blob.id, &blob.name).await?;
        }
        Ok(leftovers.len())
    }

    /// [`sweep`](Self::sweep)'s database step, in one read transaction: of `blobs`, this
    /// namespace's bytes as listed, those stored more than a day before `now` that no
    /// chunk records, to delete next.
    pub async fn unrecorded(&self, blobs: Vec<StoredBlob>, now: i64) -> ApiResult<Vec<StoredBlob>> {
        let cutoff = now - LEFTOVER_AGE_SECS;
        let mut tx = self.store.read_namespace(self.id).await?;
        let mut unrecorded = Vec::new();
        for blob in blobs {
            if blob.stored_at < cutoff && tx.chunk_name(blob.id).await?.as_ref() != Some(&blob.name)
            {
                unrecorded.push(blob);
            }
        }
        Ok(unrecorded)
    }

    /// Removes everything the namespace holds, for deleting its owner: the chunk bytes
    /// first, then the records, so that a failure part-way leaves records that still name
    /// what is left, and the call can be made again.
    pub async fn purge(&self) -> ApiResult<()> {
        for blob in self.blobs.list(self.id).await? {
            self.blobs.delete(self.id, blob.id, &blob.name).await?;
        }
        self.forget_everything().await
    }

    /// [`purge`](Self::purge)'s database step, in one write transaction: removes every
    /// entry, revision and chunk record. The chunk bytes are deleted separately.
    pub async fn forget_everything(&self) -> ApiResult<()> {
        let mut tx = self.store.write_namespace(self.id).await?;
        tx.purge().await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Deletes bytes nothing records. A failure is only logged: the daily sweep removes them.
pub async fn discard<B: BlobStore>(
    blobs: &B,
    namespace: NamespaceId,
    id: ChunkId,
    name: &BlobName,
) {
    if let Err(e) = blobs.delete(namespace, id, name).await {
        tracing::warn!("could not remove chunk {id}'s unrecorded bytes ({e}); the sweep will");
    }
}
