//! Storage behind traits, split by what owns the data, so the rules are written once and
//! backends can change.
//!
//! Accounts ([`AccountStore`], [`AccountTx`]) own users, invites, devices, mounts and
//! which user owns each namespace. A namespace ([`NamespaceStore`], [`NamespaceTx`]) owns
//! its entries, revisions, chunk records, sequence counter and usage. Neither pair reads
//! or writes the other's data, so each can live on its own: one Durable Object for the
//! accounts and one per namespace, say. A backend answers small, dialect-neutral
//! questions and never decides anything itself, and is done when it passes the
//! conformance suites in `crate::conformance`.
//!
//! # Contracts
//!
//! A namespace backend must guarantee:
//!
//! 1. **Writes are serialized.** Write transactions on the same namespace never
//!    interleave: each observes the complete effects of those committed before it, from
//!    its first read to its commit. Checks made inside a write transaction therefore still
//!    hold when it commits.
//! 2. **Reads are consistent.** A read transaction sees one snapshot for its whole life,
//!    so a paged feed never mixes states.
//! 3. **Sequence values become visible in order.** Because of (1), a reader never sees
//!    the value N+1 committed while N is not.
//! 4. **A namespace with nothing in it yet reads as empty,** with sequence value and
//!    usage 0.
//!
//! An accounts backend must serialize its write transactions with each other and give
//! each read transaction one snapshot.
//!
//! SQLite meets both with one writer for everything and `BEGIN IMMEDIATE`.
//!
//! # Per transaction, or per call
//!
//! On SQLite, isolation and rollback are per transaction: a read transaction keeps its
//! snapshot while a write commits elsewhere, and a write transaction dropped without
//! [`NamespaceTx::commit`] rolls back alone, mid-call. A Durable Object cannot run
//! `BEGIN`: it runs one call at a time, inside `storage.transaction()`, so isolation and
//! rollback are per call. Nothing else can run during a call, and a call that abandons a
//! transaction that wrote rolls back whole.
//!
//! A call that answers an error keeps what it committed, on both: a failed sign-in
//! commits its count, then answers 401. The one difference left is a call that commits
//! one transaction and then abandons another, which keeps the first on SQLite and loses
//! both on a Durable Object. No rule does that.
//!
//! Every rule runs as one call, so the per-call guarantee is all the rules need. The
//! conformance cases that check the per-transaction form within one call
//! (`reads_see_one_snapshot`, `uncommitted_writes_roll_back`,
//! `a_failed_signup_leaves_nothing`, and those racing threads on one store) are SQLite's.
//! A Durable Object's backend checks the same guarantees between calls instead.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::DeviceId;

use crate::blob::BlobName;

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

/// Any error converts, so `?` works on a backend's own errors. `StoreError` itself is
/// not a `std::error::Error`, which is what keeps this conversion coherent, as with
/// `anyhow::Error`.
impl<E: std::error::Error + Send + Sync + 'static> From<E> for StoreError {
    fn from(e: E) -> Self {
        StoreError(Box::new(e))
    }
}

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
    /// The quota the user is created with: none, unlimited.
    pub quota_bytes: Option<u64>,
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

/// A user as `admin users` lists them, before their usage is added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserListing {
    pub id: UserId,
    pub username: String,
    pub disabled: bool,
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

/// Opens accounts transactions. See the module docs for the contract.
pub trait AccountStore: Clone + Send + Sync + 'static {
    type Tx: AccountTx;

    /// A read-only transaction with a consistent snapshot.
    fn read_accounts(&self) -> impl Future<Output = StoreResult<Self::Tx>> + Send;

    /// A write transaction, serialized with every other accounts write.
    fn write_accounts(&self) -> impl Future<Output = StoreResult<Self::Tx>> + Send;
}

/// The questions and changes the account rules need, inside one transaction.
///
/// Dropping a transaction without calling [`AccountTx::commit`] rolls it back.
pub trait AccountTx: Send + Sized {
    /// Commits, and ends the transaction: nothing can use it after.
    fn commit(self) -> impl Future<Output = StoreResult<()>> + Send;

    /// Fails if the database is unreachable.
    fn ping(&mut self) -> impl Future<Output = StoreResult<()>> + Send;

    // Invites and users.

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
    /// Every user, by username.
    fn user_listings(&mut self) -> impl Future<Output = StoreResult<Vec<UserListing>>> + Send;
    /// Removes the user, their devices and invites, their mounts and the namespaces they
    /// own with every mount of those. Returns false when there is no such user. What the
    /// namespaces hold is the namespace store's to remove first ([`NamespaceTx::purge`]).
    fn delete_user(&mut self, user: UserId) -> impl Future<Output = StoreResult<bool>> + Send;

    // Namespaces: which exist, who owns them, who has them mounted.

    /// Records a new namespace and its owner. A namespace that already exists is an
    /// error, and leaves its owner as it was.
    fn insert_namespace(
        &mut self,
        namespace: NamespaceId,
        owner: UserId,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn namespace_owner(
        &mut self,
        namespace: NamespaceId,
    ) -> impl Future<Output = StoreResult<Option<UserId>>> + Send;
    /// The namespaces `user` owns.
    fn owned_namespaces(
        &mut self,
        user: UserId,
    ) -> impl Future<Output = StoreResult<Vec<NamespaceId>>> + Send;
    fn namespaces(&mut self) -> impl Future<Output = StoreResult<Vec<NamespaceId>>> + Send;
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

    // Devices.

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

    // Failed authentication attempts, for throttling. A key names a username or an IP.

    fn record_auth_failure(
        &mut self,
        key: &str,
        at: i64,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// The times of `key`'s failed attempts after `since`, oldest first.
    fn auth_failures(
        &mut self,
        key: &str,
        since: i64,
    ) -> impl Future<Output = StoreResult<Vec<i64>>> + Send;
    /// Forgets every failed attempt, for every key, at or before `before`.
    fn forget_auth_failures(&mut self, before: i64)
    -> impl Future<Output = StoreResult<()>> + Send;
}

/// Opens transactions on one namespace. See the module docs for the contract.
pub trait NamespaceStore: Clone + Send + Sync + 'static {
    type Tx: NamespaceTx;

    /// A read-only transaction on `namespace`, with a consistent snapshot.
    fn read_namespace(
        &self,
        namespace: NamespaceId,
    ) -> impl Future<Output = StoreResult<Self::Tx>> + Send;

    /// A write transaction on `namespace`, serialized with every other one on it.
    fn write_namespace(
        &self,
        namespace: NamespaceId,
    ) -> impl Future<Output = StoreResult<Self::Tx>> + Send;
}

/// The questions and changes the sync and chunk rules need, inside one transaction on
/// the namespace it was opened on.
///
/// Dropping a transaction without calling [`NamespaceTx::commit`] rolls it back.
pub trait NamespaceTx: Send + Sized {
    /// Commits, and ends the transaction: nothing can use it after.
    fn commit(self) -> impl Future<Output = StoreResult<()>> + Send;

    // Entries and revisions.

    /// The entry's current state, deleted or not.
    fn entry(
        &mut self,
        entry: EntryId,
    ) -> impl Future<Output = StoreResult<Option<EntryRow>>> + Send;
    fn revision(
        &mut self,
        entry: EntryId,
        rev: u64,
    ) -> impl Future<Output = StoreResult<Option<RevisionRow>>> + Send;
    /// Those of the revisions `(entry, rev)` that are stored, each with its chunks, read
    /// in batches of [`BATCH`].
    fn revisions_for(
        &mut self,
        keys: &[(EntryId, u64)],
    ) -> impl Future<Output = StoreResult<HashMap<(EntryId, u64), RevisionRow>>> + Send;
    fn live_child_exists(
        &mut self,
        parent: EntryId,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Whether a live entry other than `except` in `parent` has this name tag.
    fn name_tag_taken(
        &mut self,
        parent: EntryId,
        name_tag: NameTag,
        except: Option<EntryId>,
    ) -> impl Future<Output = StoreResult<bool>> + Send;
    /// Increments and returns the sequence counter.
    fn next_seq(&mut self) -> impl Future<Output = StoreResult<u64>> + Send;
    /// The current sequence value: 0 before anything was committed.
    fn seq(&mut self) -> impl Future<Output = StoreResult<u64>> + Send;
    /// Inserts or replaces the entry's current state.
    fn put_entry(&mut self, entry: &EntryRow) -> impl Future<Output = StoreResult<()>> + Send;
    /// Stores a revision and its chunk list, and marks those chunks referenced.
    fn insert_revision(
        &mut self,
        revision: &RevisionRow,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    /// Entries with `seq > since`, in `seq` order, at most `limit` of them.
    fn changed_entries(
        &mut self,
        since: u64,
        limit: u32,
    ) -> impl Future<Output = StoreResult<Vec<EntryRow>>> + Send;
    /// Revisions with `seq > since`, in `seq` order, at most `limit` of them, each with
    /// its chunks: superseded revisions and those of deleted entries included.
    fn revisions_since(
        &mut self,
        since: u64,
        limit: u32,
    ) -> impl Future<Output = StoreResult<Vec<RevisionRow>>> + Send;

    // Chunks and usage.

    /// The stored sizes of those of `ids` that are stored, read in batches of [`BATCH`].
    fn chunk_sizes(
        &mut self,
        ids: &[ChunkId],
    ) -> impl Future<Output = StoreResult<HashMap<ChunkId, u64>>> + Send;
    /// The name a stored chunk's bytes are under, if the chunk is stored.
    fn chunk_name(
        &mut self,
        id: ChunkId,
    ) -> impl Future<Output = StoreResult<Option<BlobName>>> + Send;
    fn insert_chunk(
        &mut self,
        id: ChunkId,
        size: u64,
        created_at: i64,
        name: &BlobName,
    ) -> impl Future<Output = StoreResult<()>> + Send;
    fn delete_chunk(&mut self, id: ChunkId) -> impl Future<Output = StoreResult<()>> + Send;
    /// Chunks no committed revision references, stored before `created_before`, with
    /// their sizes and names.
    fn unreferenced_chunks(
        &mut self,
        created_before: i64,
    ) -> impl Future<Output = StoreResult<Vec<(ChunkId, u64, BlobName)>>> + Send;
    fn add_usage(&mut self, delta: i64) -> impl Future<Output = StoreResult<()>> + Send;
    /// Removes everything the namespace holds: entries, revisions and chunk records. It
    /// then reads as empty, with sequence value and usage 0. The chunk bytes are the blob
    /// store's.
    fn purge(&mut self) -> impl Future<Output = StoreResult<()>> + Send;
    /// The total size of the chunks stored: 0 before anything was stored.
    fn usage(&mut self) -> impl Future<Output = StoreResult<u64>> + Send;
}

/// How many IDs a batched read takes in one query. They go as one JSON parameter, read
/// with `json_each` and `unhex`: one parameter whatever the count, and well under a
/// Durable Object's 2 MB limit on a value.
pub const BATCH: usize = 1000;

/// Chunk IDs as a JSON array of hex strings: `["ab01…", …]`.
pub fn json_ids(ids: &[ChunkId]) -> String {
    let items: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
    format!("[{}]", items.join(","))
}

/// Revision keys as a JSON array of `[entry hex, rev]` pairs.
pub fn json_revision_keys(keys: &[(EntryId, u64)]) -> String {
    let items: Vec<String> = keys
        .iter()
        .map(|(entry, rev)| format!("[\"{entry}\",{rev}]"))
        .collect();
    format!("[{}]", items.join(","))
}
