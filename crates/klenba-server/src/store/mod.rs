//! Storage behind a trait, so the sync rules are written once and backends can change.
//!
//! The rules in [`crate::sync`], [`crate::chunks`] and [`crate::accounts`] only ever talk
//! to a [`StoreTx`]. A backend answers small, dialect-neutral questions and never
//! decides anything itself. Adding a backend (Postgres, say) means implementing these
//! two traits and passing the conformance suite in `store::conformance`.
//!
//! # Contract
//!
//! Every backend must guarantee:
//!
//! 1. **Writes are serialized.** Write transactions that name the same namespace (and
//!    all write transactions that name none) never interleave: each one observes the
//!    complete effects of those committed before it, from its first read to its commit.
//!    Checks made inside a write transaction therefore still hold when it commits.
//! 2. **The write lock outlives the commit.** A write transaction keeps its lock after
//!    [`StoreTx::commit`] until the transaction value is dropped, so work that must follow
//!    the database commit (such as deleting chunk files) happens before anyone else writes.
//! 3. **Reads are consistent.** A read transaction sees one snapshot for its whole life,
//!    so a paged changes feed never mixes states.
//! 4. **Sequence values become visible in order.** Because of (1), a reader never sees a
//!    namespace's `seq` value N+1 committed while N is not.
//!
//! SQLite meets these with one writer and `BEGIN IMMEDIATE`. A Postgres backend must take
//! a per-namespace advisory lock (`pg_advisory_xact_lock`) when a write transaction begins.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::DeviceId;

use crate::blob::BlobName;

pub mod sqlite;

#[cfg(test)]
pub(crate) mod conformance;

pub use sqlite::SqliteStore;

/// A storage failure. Always an internal error to clients.
#[derive(Debug)]
pub struct StoreError(Box<dyn std::error::Error + Send + Sync>);

impl StoreError {
    pub fn new(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        StoreError(error.into())
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "storage error: {}", self.0)
    }
}

impl std::error::Error for StoreError {}

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: UserId,
    pub username: String,
    pub disabled: bool,
    pub quota_bytes: Option<u64>,
    pub created_at: i64,
    pub password_verifier: [u8; 32],
    pub recovery_verifier: [u8; 32],
    pub bundle: Vec<u8>,
    pub bundle_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRow {
    pub code_hash: [u8; 32],
    pub username: String,
    pub user_id: UserId,
    pub namespace_id: NamespaceId,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    pub token_hash: [u8; 32],
    pub created_at: i64,
    pub last_seen_at: i64,
}

/// What `admin users` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub username: String,
    pub disabled: bool,
    pub usage_bytes: u64,
    pub quota_bytes: Option<u64>,
    pub devices: u64,
}

/// An entry's current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRow {
    pub entry_id: EntryId,
    pub parent_id: EntryId,
    pub kind: EntryKind,
    pub name_tag: NameTag,
    pub rev: u64,
    pub deleted: bool,
    pub seq: u64,
}

/// One committed revision of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionRow {
    pub entry_id: EntryId,
    pub rev: u64,
    /// The sequence value of the operation that created this revision.
    pub seq: u64,
    pub parent_id: EntryId,
    pub kind: EntryKind,
    pub name_tag: NameTag,
    pub deleted: bool,
    pub encrypted_metadata: Vec<u8>,
    pub device_id: Option<DeviceId>,
    pub created_at: i64,
    pub chunks: Vec<ChunkRef>,
}

/// Opens transactions. See the module docs for the contract every backend must meet.
pub trait Store: Clone + Send + Sync + 'static {
    type Tx: StoreTx;

    /// A read-only transaction with a consistent snapshot.
    fn begin_read(&self) -> impl Future<Output = StoreResult<Self::Tx>> + Send;

    /// A write transaction, serialized with every other write transaction on `namespace`
    /// (or, with `None`, with every other un-namespaced write).
    fn begin_write(
        &self,
        namespace: Option<NamespaceId>,
    ) -> impl Future<Output = StoreResult<Self::Tx>> + Send;
}

/// The questions and changes the rules need, inside one transaction.
///
/// Dropping a transaction without calling [`StoreTx::commit`] rolls it back.
pub trait StoreTx: Send {
    /// Commits. The write lock is held until the transaction is dropped (contract 2).
    fn commit(&mut self) -> impl Future<Output = StoreResult<()>> + Send;

    /// Fails if the database is unreachable.
    fn ping(&mut self) -> impl Future<Output = StoreResult<()>> + Send;

    // Invites, users, namespaces and devices.

    fn insert_invite(&mut self, invite: &InviteRow)
    -> impl Future<Output = StoreResult<()>> + Send;
    fn invite(
        &mut self,
        code_hash: &[u8; 32],
    ) -> impl Future<Output = StoreResult<Option<InviteRow>>> + Send;
    fn mark_invite_used(
        &mut self,
        code_hash: &[u8; 32],
        at: i64,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Whether an account, or an unused invite expiring after `now`, has this username.
    fn username_reserved(
        &mut self,
        username: &str,
        now: i64,
    ) -> impl Future<Output = StoreResult<bool>> + Send;

    fn insert_user(&mut self, user: &UserRow) -> impl Future<Output = StoreResult<()>> + Send;
    fn user(&mut self, id: UserId) -> impl Future<Output = StoreResult<Option<UserRow>>> + Send;
    fn user_by_username(
        &mut self,
        username: &str,
    ) -> impl Future<Output = StoreResult<Option<UserRow>>> + Send;
    /// Replaces the bundle, and each verifier given.
    fn update_bundle(
        &mut self,
        user: UserId,
        bundle: &[u8],
        bundle_rev: u64,
        password_verifier: Option<[u8; 32]>,
        recovery_verifier: Option<[u8; 32]>,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Returns false when there is no such user.
    fn set_disabled(
        &mut self,
        username: &str,
        disabled: bool,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Returns false when there is no such user.
    fn set_quota(
        &mut self,
        username: &str,
        quota_bytes: Option<u64>,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    fn user_summaries(&mut self) -> impl Future<Output = StoreResult<Vec<UserSummary>>> + Send;

    fn insert_namespace(
        &mut self,
        namespace: NamespaceId,
        owner: UserId,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn insert_mount(
        &mut self,
        user: UserId,
        namespace: NamespaceId,
        path: &str,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn mounts(
        &mut self,
        user: UserId,
    ) -> impl Future<Output = StoreResult<Vec<(NamespaceId, String)>>> + Send;
    fn namespaces(&mut self) -> impl Future<Output = StoreResult<Vec<NamespaceId>>> + Send;

    fn insert_device(&mut self, device: &DeviceRow)
    -> impl Future<Output = StoreResult<()>> + Send;
    fn device_by_token(
        &mut self,
        token_hash: &[u8; 32],
    ) -> impl Future<Output = StoreResult<Option<DeviceRow>>> + Send;
    fn devices(&mut self, user: UserId)
    -> impl Future<Output = StoreResult<Vec<DeviceRow>>> + Send;
    /// Returns false when the user has no such device.
    fn delete_device(
        &mut self,
        user: UserId,
        device: DeviceId,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    fn touch_device(
        &mut self,
        device: DeviceId,
        at: i64,
    ) -> impl Future<Output = StoreResult<()>> + Send;

    // Entries and revisions.

    /// The entry's current state, deleted or not.
    fn entry(
        &mut self,
        namespace: NamespaceId,
        entry: EntryId,
    ) -> impl Future<Output = StoreResult<Option<EntryRow>>> + Send;
    fn revision(
        &mut self,
        namespace: NamespaceId,
        entry: EntryId,
        rev: u64,
    ) -> impl Future<Output = StoreResult<Option<RevisionRow>>> + Send;
    fn live_child_exists(
        &mut self,
        namespace: NamespaceId,
        parent: EntryId,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Whether a live entry other than `except` in `parent` has this name tag.
    fn name_tag_taken(
        &mut self,
        namespace: NamespaceId,
        parent: EntryId,
        name_tag: NameTag,
        except: Option<EntryId>,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Increments and returns the namespace's sequence counter.
    fn next_seq(&mut self, namespace: NamespaceId)
    -> impl Future<Output = StoreResult<u64>> + Send;
    /// The namespace's current sequence value, or None if it does not exist.
    fn seq(
        &mut self,
        namespace: NamespaceId,
    ) -> impl Future<Output = StoreResult<Option<u64>>> + Send;
    /// Inserts or replaces the entry's current state.
    fn put_entry(
        &mut self,
        namespace: NamespaceId,
        entry: &EntryRow,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Stores a revision and its chunk list, and marks those chunks referenced.
    fn insert_revision(
        &mut self,
        namespace: NamespaceId,
        revision: &RevisionRow,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Entries with `seq > since`, in `seq` order, at most `limit` of them.
    fn changed_entries(
        &mut self,
        namespace: NamespaceId,
        since: u64,
        limit: u32,
    ) -> impl Future<Output = StoreResult<Vec<EntryRow>>> + Send;
    /// Revisions with `seq > since`, in `seq` order, at most `limit` of them, each with
    /// its chunks: superseded revisions and those of deleted entries included.
    fn revisions_since(
        &mut self,
        namespace: NamespaceId,
        since: u64,
        limit: u32,
    ) -> impl Future<Output = StoreResult<Vec<RevisionRow>>> + Send;

    // Chunks and usage.

    /// The stored sizes of those of `ids` that are stored in the namespace.
    fn chunk_sizes(
        &mut self,
        namespace: NamespaceId,
        ids: &[ChunkId],
    ) -> impl Future<Output = StoreResult<HashMap<ChunkId, u64>>> + Send;
    /// The name a stored chunk's bytes are under, if the chunk is stored.
    fn chunk_name(
        &mut self,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> impl Future<Output = StoreResult<Option<BlobName>>> + Send;
    fn insert_chunk(
        &mut self,
        namespace: NamespaceId,
        id: ChunkId,
        size: u64,
        created_at: i64,
        name: &BlobName,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn delete_chunk(
        &mut self,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Chunks no committed revision references, stored before `created_before`, with
    /// their sizes and names.
    fn unreferenced_chunks(
        &mut self,
        namespace: NamespaceId,
        created_before: i64,
    ) -> impl Future<Output = StoreResult<Vec<(ChunkId, u64, BlobName)>>> + Send;
    /// Whether any chunk is stored, in any namespace.
    fn has_chunks(&mut self) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Every chunk after `after`, in order of namespace and ID, at most `limit` of them:
    /// namespace, ID, size and name.
    fn chunks_after(
        &mut self,
        after: Option<(NamespaceId, ChunkId)>,
        limit: u32,
    ) -> impl Future<Output = StoreResult<Vec<(NamespaceId, ChunkId, u64, BlobName)>>> + Send;
    /// Records `name` as every chunk's name, as moving them to another store does.
    fn set_every_chunk_name(
        &mut self,
        name: &BlobName,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// A fact about the server itself, such as `chunk_store`.
    fn server_meta(
        &mut self,
        key: &str,
    ) -> impl Future<Output = StoreResult<Option<String>>> + Send;
    fn set_server_meta(
        &mut self,
        key: &str,
        value: &str,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn add_usage(
        &mut self,
        namespace: NamespaceId,
        delta: i64,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// The total stored bytes of the namespaces the user owns.
    fn user_usage(&mut self, user: UserId) -> impl Future<Output = StoreResult<u64>> + Send;
    fn namespace_owner(
        &mut self,
        namespace: NamespaceId,
    ) -> impl Future<Output = StoreResult<Option<UserId>>> + Send;
}
