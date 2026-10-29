//! klenba's client/server protocol: the JSON bodies of every `/v1` endpoint, the error
//! and conflict codes, and the limits both sides enforce. Types only; how they travel is
//! up to the caller. `docs/protocol.md` describes the endpoints.

use std::collections::BTreeMap;
use std::fmt;

use klenba_core::metadata::EntryKind;
use klenba_core::types::{ChunkRef as CoreChunkRef, Entry, Revision};
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use serde::{Deserialize, Serialize};

pub mod codec;
pub mod export;
pub mod limits;

use codec::{b64, b64_array, hex, hex_map, hex_opt, hex_vec, kind};
use export::{AccountsImport, BackupManifest, Export};

/// Every endpoint lives under this prefix.
pub const API_PREFIX: &str = "/v1";

/// Identifies one signed-in device of a user.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId([u8; 16]);

impl DeviceId {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        UserId::from_hex(s).map(|id| Self(*id.as_bytes()))
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.to_hex())
    }
}

// ---- Errors -------------------------------------------------------------------------

/// The body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorCode,
    pub message: String,
}

/// Machine-readable error codes. Each maps to one HTTP status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 400: the request is malformed or breaks a rule.
    Malformed,
    /// 401: missing, unknown or revoked device token, or a wrong key.
    Unauthenticated,
    /// 403: disabled user, or a namespace not mounted for the user.
    Forbidden,
    /// 404
    NotFound,
    /// 409: the key bundle changed since the revision the client expected.
    BundleConflict,
    /// 413
    TooLarge,
    /// 429: too many failed attempts; see `Retry-After`.
    Throttled,
    /// 507: the upload would exceed the user's quota.
    OverQuota,
    /// 500
    Internal,
    /// 503: the server cannot use its database just now; try again later.
    Unavailable,
}

impl ErrorCode {
    pub const ALL: &[ErrorCode] = &[
        ErrorCode::Malformed,
        ErrorCode::Unauthenticated,
        ErrorCode::Forbidden,
        ErrorCode::NotFound,
        ErrorCode::BundleConflict,
        ErrorCode::TooLarge,
        ErrorCode::Throttled,
        ErrorCode::OverQuota,
        ErrorCode::Internal,
        ErrorCode::Unavailable,
    ];

    pub fn http_status(self) -> u16 {
        match self {
            ErrorCode::Malformed => 400,
            ErrorCode::Unauthenticated => 401,
            ErrorCode::Forbidden => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::BundleConflict => 409,
            ErrorCode::TooLarge => 413,
            ErrorCode::Throttled => 429,
            ErrorCode::OverQuota => 507,
            ErrorCode::Internal => 500,
            ErrorCode::Unavailable => 503,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Malformed => "malformed",
            ErrorCode::Unauthenticated => "unauthenticated",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::NotFound => "not_found",
            ErrorCode::BundleConflict => "bundle_conflict",
            ErrorCode::TooLarge => "too_large",
            ErrorCode::Throttled => "throttled",
            ErrorCode::OverQuota => "over_quota",
            ErrorCode::Internal => "internal",
            ErrorCode::Unavailable => "unavailable",
        }
    }
}

// ---- Accounts -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteInfo {
    pub username: String,
    #[serde(with = "hex")]
    pub user_id: UserId,
    #[serde(with = "hex")]
    pub namespace_id: NamespaceId,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignupRequest {
    pub invite_code: String,
    /// The key bundle, encoded as `klenba_core::keys::KeyBundle::encode` produces.
    #[serde(with = "b64")]
    pub bundle: Vec<u8>,
    #[serde(with = "b64_array")]
    pub password_auth_key: [u8; 32],
    #[serde(with = "b64_array")]
    pub recovery_auth_key: [u8; 32],
    pub device_name: String,
}

/// A newly signed-in device: its ID and the token it sends as `Authorization: Bearer`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSession {
    #[serde(with = "hex")]
    pub device_id: DeviceId,
    pub device_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreloginRequest {
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreloginResponse {
    #[serde(with = "b64_array")]
    pub salt: [u8; 16],
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    #[serde(with = "b64_array")]
    pub password_auth_key: [u8; 32],
    pub device_name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginResponse {
    #[serde(with = "hex")]
    pub device_id: DeviceId,
    pub device_token: String,
    #[serde(with = "b64")]
    pub bundle: Vec<u8>,
    pub bundle_rev: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverRequest {
    pub username: String,
    #[serde(with = "b64_array")]
    pub recovery_auth_key: [u8; 32],
    #[serde(with = "b64")]
    pub new_bundle: Vec<u8>,
    #[serde(with = "b64_array")]
    pub new_password_auth_key: [u8; 32],
    pub device_name: String,
}

/// Proves the recovery key to fetch the key bundle, before resetting the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverBundleRequest {
    pub username: String,
    #[serde(with = "b64_array")]
    pub recovery_auth_key: [u8; 32],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverBundleResponse {
    #[serde(with = "b64")]
    pub bundle: Vec<u8>,
    pub bundle_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mount {
    #[serde(with = "hex")]
    pub namespace_id: NamespaceId,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountResponse {
    pub username: String,
    #[serde(with = "hex")]
    pub user_id: UserId,
    #[serde(with = "b64")]
    pub bundle: Vec<u8>,
    pub bundle_rev: u64,
    pub usage_bytes: u64,
    pub quota_bytes: Option<u64>,
    pub mounts: Vec<Mount>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordChangeRequest {
    #[serde(with = "b64_array")]
    pub current_password_auth_key: [u8; 32],
    /// The bundle revision the client based its change on.
    pub bundle_rev: u64,
    #[serde(with = "b64")]
    pub new_bundle: Vec<u8>,
    #[serde(with = "b64_array")]
    pub new_password_auth_key: [u8; 32],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryKeyChangeRequest {
    #[serde(with = "b64_array")]
    pub current_password_auth_key: [u8; 32],
    pub bundle_rev: u64,
    #[serde(with = "b64")]
    pub new_bundle: Vec<u8>,
    #[serde(with = "b64_array")]
    pub new_recovery_auth_key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleUpdated {
    pub bundle_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    #[serde(with = "hex")]
    pub device_id: DeviceId,
    pub name: String,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub last_seen_at: i64,
    /// Whether this is the device making the request.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesResponse {
    pub devices: Vec<DeviceInfo>,
}

// ---- Admin --------------------------------------------------------------------------
//
// The owner's routes, for a server with no machine to run `klenba-server admin` on. They
// take an admin token, not a device token.

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminInviteRequest {
    pub username: String,
    /// The quota the account has once it is created: none, unlimited. Set on the invite
    /// because a quota cannot be set on a user who does not exist yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
}

/// A one-time invite code for a new user.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminInviteResponse {
    pub code: String,
    /// Unix seconds.
    pub expires_at: i64,
}

/// A user as the owner sees them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUser {
    pub username: String,
    pub disabled: bool,
    /// The total of the namespaces the user owns.
    pub usage_bytes: u64,
    /// None: unlimited.
    pub quota_bytes: Option<u64>,
    pub devices: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUsersResponse {
    pub users: Vec<AdminUser>,
}

/// Whether a username cannot be given out: it has an account, or an unused invite that has
/// not expired. The same rule that refuses an invite for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminReservedResponse {
    pub reserved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDisabledRequest {
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminQuotaRequest {
    /// None: unlimited.
    pub quota_bytes: Option<u64>,
}

/// A backup in the bucket, as `klenba admin restore-backup` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBackup {
    /// The UTC time it was taken, as `20261001T030000Z`.
    pub name: String,
    /// Unix seconds.
    pub taken_at: i64,
    /// Its size in the bucket, in bytes.
    pub size: u64,
}

/// The server's backups, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBackupsResponse {
    pub backups: Vec<AdminBackup>,
}

/// The backup just taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminBackupResponse {
    pub name: String,
}

// Keep secrets out of debug output.
macro_rules! redacted_debug {
    ($($t:ty),*) => {$(
        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($t), " { <redacted> }"))
            }
        }
    )*};
}

redacted_debug!(
    SignupRequest,
    DeviceSession,
    LoginRequest,
    LoginResponse,
    RecoverRequest,
    RecoverBundleRequest,
    RecoverBundleResponse,
    PasswordChangeRequest,
    RecoveryKeyChangeRequest,
    AdminInviteResponse,
    Export,
    AccountsImport,
    BackupManifest
);

// ---- Chunks -------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingChunksRequest {
    #[serde(with = "hex_vec")]
    pub ids: Vec<ChunkId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingChunksResponse {
    #[serde(with = "hex_vec")]
    pub missing: Vec<ChunkId>,
}

/// A chunk referenced by a file revision: its ID and the length of its envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkRef {
    #[serde(with = "hex")]
    pub id: ChunkId,
    pub len: u32,
}

impl From<CoreChunkRef> for ChunkRef {
    fn from(c: CoreChunkRef) -> Self {
        ChunkRef {
            id: c.id,
            len: c.encrypted_len,
        }
    }
}

impl From<ChunkRef> for CoreChunkRef {
    fn from(c: ChunkRef) -> Self {
        CoreChunkRef {
            id: c.id,
            encrypted_len: c.len,
        }
    }
}

// ---- Sync ---------------------------------------------------------------------------

/// An entry's current state, as the changes feed and conflict results report it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryState {
    #[serde(with = "hex")]
    pub entry_id: EntryId,
    #[serde(with = "hex")]
    pub parent_id: EntryId,
    #[serde(with = "kind")]
    pub kind: EntryKind,
    #[serde(with = "hex")]
    pub name_tag: NameTag,
    pub rev: u64,
    pub deleted: bool,
    /// Empty for deleted entries.
    #[serde(with = "b64")]
    pub encrypted_metadata: Vec<u8>,
    pub chunks: Vec<ChunkRef>,
}

impl EntryState {
    /// The same entry as the format's shared type, in namespace `namespace_id`.
    pub fn into_entry(self, namespace_id: NamespaceId) -> Entry {
        Entry {
            namespace_id,
            entry_id: self.entry_id,
            parent_id: self.parent_id,
            kind: self.kind,
            name_tag: self.name_tag,
            current: Revision {
                rev: self.rev,
                kind: self.kind,
                encrypted_metadata: self.encrypted_metadata,
                chunks: self.chunks.into_iter().map(Into::into).collect(),
            },
            deleted: self.deleted,
        }
    }
}

impl From<&Entry> for EntryState {
    fn from(e: &Entry) -> Self {
        EntryState {
            entry_id: e.entry_id,
            parent_id: e.parent_id,
            kind: e.kind,
            name_tag: e.name_tag,
            rev: e.current.rev,
            deleted: e.deleted,
            encrypted_metadata: e.current.encrypted_metadata.clone(),
            chunks: e.current.chunks.iter().copied().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesResponse {
    pub entries: Vec<EntryState>,
    /// Pass as `since` next time.
    pub cursor: u64,
    /// Whether another page is waiting.
    pub more: bool,
}

/// One revision of an entry, as the revision feed reports it: superseded revisions and
/// those of deleted entries too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionState {
    #[serde(with = "hex")]
    pub entry_id: EntryId,
    pub rev: u64,
    /// The sequence value of the operation that saved it.
    pub seq: u64,
    #[serde(with = "hex")]
    pub parent_id: EntryId,
    #[serde(with = "kind")]
    pub kind: EntryKind,
    #[serde(with = "hex")]
    pub name_tag: NameTag,
    pub deleted: bool,
    /// Empty for a deletion.
    #[serde(with = "b64")]
    pub encrypted_metadata: Vec<u8>,
    pub chunks: Vec<ChunkRef>,
    /// When it was saved, in Unix seconds.
    pub created_at: i64,
    /// The device that saved it, when the server knows.
    #[serde(with = "hex_opt")]
    pub device_id: Option<DeviceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionsResponse {
    pub revisions: Vec<RevisionState>,
    /// Pass as `since` next time.
    pub cursor: u64,
    /// Whether another page is waiting.
    pub more: bool,
}

/// One change to commit. Every operation except `delete` carries the kind the client
/// believes the entry has; the server refuses a change of kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Create {
        #[serde(with = "hex")]
        entry_id: EntryId,
        #[serde(with = "hex")]
        parent_id: EntryId,
        #[serde(with = "kind")]
        kind: EntryKind,
        #[serde(with = "hex")]
        name_tag: NameTag,
        #[serde(with = "b64")]
        encrypted_metadata: Vec<u8>,
        chunks: Vec<ChunkRef>,
    },
    Update {
        #[serde(with = "hex")]
        entry_id: EntryId,
        base_rev: u64,
        #[serde(with = "kind")]
        kind: EntryKind,
        #[serde(with = "b64")]
        encrypted_metadata: Vec<u8>,
        chunks: Vec<ChunkRef>,
    },
    Move {
        #[serde(with = "hex")]
        entry_id: EntryId,
        base_rev: u64,
        #[serde(with = "kind")]
        kind: EntryKind,
        #[serde(with = "hex")]
        parent_id: EntryId,
        #[serde(with = "hex")]
        name_tag: NameTag,
        #[serde(with = "b64")]
        encrypted_metadata: Vec<u8>,
    },
    Delete {
        #[serde(with = "hex")]
        entry_id: EntryId,
        base_rev: u64,
    },
}

impl Op {
    pub fn entry_id(&self) -> EntryId {
        match self {
            Op::Create { entry_id, .. }
            | Op::Update { entry_id, .. }
            | Op::Move { entry_id, .. }
            | Op::Delete { entry_id, .. } => *entry_id,
        }
    }

    pub fn encrypted_metadata(&self) -> Option<&[u8]> {
        match self {
            Op::Create {
                encrypted_metadata, ..
            }
            | Op::Update {
                encrypted_metadata, ..
            }
            | Op::Move {
                encrypted_metadata, ..
            } => Some(encrypted_metadata),
            Op::Delete { .. } => None,
        }
    }

    /// The chunks a create or update lists.
    pub fn chunks(&self) -> &[ChunkRef] {
        match self {
            Op::Create { chunks, .. } | Op::Update { chunks, .. } => chunks,
            Op::Move { .. } | Op::Delete { .. } => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRequest {
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitResponse {
    /// One per operation, in order.
    pub results: Vec<OpResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpResult {
    Ok {
        rev: u64,
        seq: u64,
    },
    Conflict {
        code: ConflictCode,
        /// The entry's current state, if it exists.
        current: Option<EntryState>,
    },
}

/// Why an operation was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictCode {
    /// `create` used an entry ID already used in this namespace.
    Exists,
    NotFound,
    Deleted,
    /// `base_rev` is not the entry's current revision.
    Stale,
    ParentMissing,
    ParentNotFolder,
    NameTaken,
    Cycle,
    NotEmpty,
    KindChanged,
    MissingChunks,
    FolderHasChunks,
}

impl ConflictCode {
    pub const ALL: &[ConflictCode] = &[
        ConflictCode::Exists,
        ConflictCode::NotFound,
        ConflictCode::Deleted,
        ConflictCode::Stale,
        ConflictCode::ParentMissing,
        ConflictCode::ParentNotFolder,
        ConflictCode::NameTaken,
        ConflictCode::Cycle,
        ConflictCode::NotEmpty,
        ConflictCode::KindChanged,
        ConflictCode::MissingChunks,
        ConflictCode::FolderHasChunks,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ConflictCode::Exists => "exists",
            ConflictCode::NotFound => "not_found",
            ConflictCode::Deleted => "deleted",
            ConflictCode::Stale => "stale",
            ConflictCode::ParentMissing => "parent_missing",
            ConflictCode::ParentNotFolder => "parent_not_folder",
            ConflictCode::NameTaken => "name_taken",
            ConflictCode::Cycle => "cycle",
            ConflictCode::NotEmpty => "not_empty",
            ConflictCode::KindChanged => "kind_changed",
            ConflictCode::MissingChunks => "missing_chunks",
            ConflictCode::FolderHasChunks => "folder_has_chunks",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitRequest {
    #[serde(with = "hex_map")]
    pub cursors: BTreeMap<NamespaceId, u64>,
    /// Seconds; defaults to [`limits::WAIT_DEFAULT_SECS`], capped at [`limits::WAIT_MAX_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitResponse {
    #[serde(with = "hex_vec")]
    pub changed: Vec<NamespaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    /// The commit the server was built from: `8c57aad`, `8c57aad-dirty` or `unknown`. A
    /// server on Cloudflare reports it; the home server and older Workers don't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}
