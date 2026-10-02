//! One namespace behind coarse calls: commits with conflict detection and the tree
//! rules, the changes and revision feeds, which chunks are stored, recording uploads
//! against a quota, cleanup, and waiting for changes.
//!
//! Every call is at most one transaction on the namespace, never touches accounts, and
//! takes and returns plain data. The caller has already checked that the user may use the
//! namespace. That is what lets a namespace live on its own, as one Durable Object with
//! its own storage, bucket binding and waiters.

mod chunks;
mod commit;

use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::limits::MAX_CHANGES_PAGE;
use klenba_protocol::{ChangesResponse, RevisionState, RevisionsResponse};

pub use chunks::discard;
pub use chunks::{LEFTOVER_AGE_SECS, QuotaLimit, RecordOutcome, UNCOMMITTED_TTL_SECS};
pub use commit::entry_state;

use crate::blob::BlobStore;
use crate::error::{ApiError, ApiResult};
use crate::notify::Notifier;
use crate::store::{NamespaceStore, NamespaceTx};

/// A namespace: its storage, the bucket its chunk bytes are in, and whoever waits on it.
#[derive(Clone)]
pub struct Namespace<S, B, N> {
    store: S,
    blobs: B,
    notifier: N,
    id: NamespaceId,
}

impl<S: NamespaceStore, B: BlobStore, N: Notifier> Namespace<S, B, N> {
    pub fn new(store: S, blobs: B, notifier: N, id: NamespaceId) -> Self {
        Namespace {
            store,
            blobs,
            notifier,
            id,
        }
    }

    pub fn id(&self) -> NamespaceId {
        self.id
    }

    /// The current state of every entry changed after `since`, in sequence order.
    pub async fn changes(&self, since: u64, limit: Option<u32>) -> ApiResult<ChangesResponse> {
        check_since(since)?;
        let limit = page_limit(limit);
        let mut tx = self.store.read_namespace(self.id).await?;
        // One extra row tells us whether another page is waiting.
        let mut rows = tx.changed_entries(since, limit + 1).await?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let cursor = rows.last().map_or(since, |r| r.seq);
        let keys: Vec<(EntryId, u64)> = rows.iter().map(|r| (r.entry_id, r.rev)).collect();
        let mut revisions = tx.revisions_for(&keys).await?;
        let entries = rows
            .iter()
            .map(|row| commit::to_state(row, revisions.remove(&(row.entry_id, row.rev))))
            .collect();
        Ok(ChangesResponse {
            entries,
            cursor,
            more,
        })
    }

    /// Every revision saved after `since`, in sequence order.
    pub async fn revisions(&self, since: u64, limit: Option<u32>) -> ApiResult<RevisionsResponse> {
        check_since(since)?;
        let limit = page_limit(limit);
        let mut tx = self.store.read_namespace(self.id).await?;
        // One extra row tells us whether another page is waiting.
        let mut rows = tx.revisions_since(since, limit + 1).await?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let cursor = rows.last().map_or(since, |r| r.seq);
        let revisions = rows
            .into_iter()
            .map(|r| RevisionState {
                entry_id: r.entry_id,
                rev: r.rev,
                seq: r.seq,
                parent_id: r.parent_id,
                kind: r.kind,
                name_tag: r.name_tag,
                deleted: r.deleted,
                encrypted_metadata: r.encrypted_metadata,
                chunks: r.chunks.into_iter().map(Into::into).collect(),
                created_at: r.created_at,
                device_id: r.device_id,
            })
            .collect();
        Ok(RevisionsResponse {
            revisions,
            cursor,
            more,
        })
    }

    /// The current sequence value: 0 before anything was committed.
    pub async fn seq(&self) -> ApiResult<u64> {
        Ok(self.store.read_namespace(self.id).await?.seq().await?)
    }

    /// The total size of the chunks stored.
    pub async fn usage(&self) -> ApiResult<u64> {
        Ok(self.store.read_namespace(self.id).await?.usage().await?)
    }

    /// The namespace's latest sequence value as commits publish it, for waiting on
    /// the next. Subscribe before reading [`Namespace::seq`], so a commit in between is
    /// not missed.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.notifier.subscribe(self.id)
    }
}

/// A feed's cursor: a sequence value, which a database keeps as a signed 64-bit integer.
fn check_since(since: u64) -> ApiResult<()> {
    if since > i64::MAX as u64 {
        return Err(ApiError::malformed("since is out of range"));
    }
    Ok(())
}

fn page_limit(asked: Option<u32>) -> u32 {
    asked.unwrap_or(MAX_CHANGES_PAGE).clamp(1, MAX_CHANGES_PAGE)
}
