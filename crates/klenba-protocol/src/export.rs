//! The file a home server writes for the move to Cloudflare (`klenba-server admin
//! export`), which `klenba admin import` loads into a Worker: everything the server's
//! database holds, and its server secret.
//!
//! Secrets are only as the database keeps them: hashes of device tokens, auth keys and
//! invite codes. Key bundles and metadata are encrypted. The one plain secret is the
//! server secret, which gives unknown usernames their stable fake salts, so the file is
//! written readable only by its owner.

use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use serde::{Deserialize, Serialize};

use crate::codec::{b64, b64_array, hex, hex_opt, kind};
use crate::{ChunkRef, DeviceId};

/// The format's version: an importer refuses any other.
pub const EXPORT_VERSION: u32 = 1;

/// Its `Debug` hides everything, as it holds the server secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Export {
    pub version: u32,
    /// Unix seconds.
    pub exported_at: i64,
    #[serde(with = "b64_array")]
    pub secret: [u8; 32],
    pub accounts: AccountsExport,
    pub namespaces: Vec<NamespaceExport>,
}

/// What the Accounts object holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountsExport {
    pub users: Vec<ExportedUser>,
    pub invites: Vec<ExportedInvite>,
    pub devices: Vec<ExportedDevice>,
    /// Which user owns each namespace.
    pub owners: Vec<ExportedOwner>,
    pub mounts: Vec<ExportedMount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedUser {
    #[serde(with = "hex")]
    pub id: UserId,
    pub username: String,
    pub disabled: bool,
    pub quota_bytes: Option<u64>,
    pub created_at: i64,
    #[serde(with = "b64_array")]
    pub password_verifier: [u8; 32],
    #[serde(with = "b64_array")]
    pub recovery_verifier: [u8; 32],
    #[serde(with = "b64")]
    pub bundle: Vec<u8>,
    pub bundle_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedInvite {
    #[serde(with = "b64_array")]
    pub code_hash: [u8; 32],
    pub username: String,
    #[serde(with = "hex")]
    pub user_id: UserId,
    #[serde(with = "hex")]
    pub namespace_id: NamespaceId,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    /// The quota the account is given when the invite is used. Absent in exports from
    /// before invites carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedDevice {
    #[serde(with = "hex")]
    pub id: DeviceId,
    #[serde(with = "hex")]
    pub user_id: UserId,
    pub name: String,
    #[serde(with = "b64_array")]
    pub token_hash: [u8; 32],
    pub created_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedOwner {
    #[serde(with = "hex")]
    pub namespace: NamespaceId,
    #[serde(with = "hex")]
    pub owner: UserId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedMount {
    #[serde(with = "hex")]
    pub user: UserId,
    #[serde(with = "hex")]
    pub namespace: NamespaceId,
    pub path: String,
}

/// What one namespace's object holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceExport {
    #[serde(with = "hex")]
    pub id: NamespaceId,
    pub seq: u64,
    pub usage_bytes: u64,
    pub entries: Vec<ExportedEntry>,
    pub revisions: Vec<ExportedRevision>,
    pub chunks: Vec<ExportedChunk>,
}

/// An entry's current state, as the namespace keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedEntry {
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
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedRevision {
    #[serde(with = "hex")]
    pub entry_id: EntryId,
    pub rev: u64,
    pub seq: u64,
    #[serde(with = "hex")]
    pub parent_id: EntryId,
    #[serde(with = "kind")]
    pub kind: EntryKind,
    #[serde(with = "hex")]
    pub name_tag: NameTag,
    pub deleted: bool,
    #[serde(with = "b64")]
    pub encrypted_metadata: Vec<u8>,
    #[serde(with = "hex_opt")]
    pub device_id: Option<DeviceId>,
    pub created_at: i64,
    pub chunks: Vec<ChunkRef>,
}

/// A stored chunk: its size, when it was stored, the name its bytes are under (none for
/// the old, unnamed form), and whether a committed revision references it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedChunk {
    #[serde(with = "hex")]
    pub id: ChunkId,
    pub size: u64,
    pub created_at: i64,
    pub blob_name: Option<String>,
    pub referenced: bool,
}

/// What `POST /v1/admin/import/accounts` takes: the accounts, and the server secret. Its
/// `Debug` hides everything.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountsImport {
    #[serde(with = "b64_array")]
    pub secret: [u8; 32],
    pub accounts: AccountsExport,
}

/// What `GET /v1/admin/import/report` answers: what the Worker holds, to compare with
/// the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub users: u64,
    pub invites: u64,
    pub devices: u64,
    pub namespaces: Vec<NamespaceReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceReport {
    #[serde(with = "hex")]
    pub id: NamespaceId,
    pub seq: u64,
    pub usage_bytes: u64,
    pub entries: u64,
    pub revisions: u64,
    pub chunks: u64,
}

/// What checking a backup answers (`klenba admin restore-backup <name> --check`): when
/// it was taken, what it holds, and whether this server would take it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupCheck {
    /// Unix seconds.
    pub taken_at: i64,
    /// What the backup holds, as the report after restoring it would say.
    pub holds: ImportReport,
    /// Why restoring it here would be refused, if it would: this server holds other data.
    pub refused: Option<String>,
    /// Whether this server already holds exactly what the backup does, as just after it
    /// was taken: restoring it here would change nothing.
    pub already_there: bool,
}

/// What restoring a backup answers: when it was taken, what it holds, and what the
/// server now reports, to compare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    /// Unix seconds.
    pub taken_at: i64,
    pub backup: ImportReport,
    pub server: ImportReport,
}

/// What an import route did with an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Imported {
    /// It was empty, and now holds what the file says.
    Imported,
    /// It already held exactly that.
    AlreadyThere,
}

/// What a streamed backup's first segment holds (`docs/format.md`, "Streamed backups"):
/// everything but the namespaces' revisions, and what each namespace's pages add up to,
/// as of the moment its copy began. Its `Debug` hides everything, as it holds the server
/// secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    /// The export format's version, [`EXPORT_VERSION`].
    pub version: u32,
    /// Unix seconds.
    pub exported_at: i64,
    #[serde(with = "b64_array")]
    pub secret: [u8; 32],
    pub accounts: AccountsExport,
    /// In the order their pages follow.
    pub namespaces: Vec<NamespaceReport>,
}

impl BackupManifest {
    /// What the server should report after restoring the backup.
    pub fn expected_report(&self) -> ImportReport {
        ImportReport {
            users: self.accounts.users.len() as u64,
            invites: self.accounts.invites.len() as u64,
            devices: self.accounts.devices.len() as u64,
            namespaces: self.namespaces.clone(),
        }
    }
}

/// Some of a namespace's revisions, in sequence order, each with its chunk list, and the
/// records of the chunks they use, each once: one page of a streamed backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPage {
    pub revisions: Vec<ExportedRevision>,
    pub chunks: Vec<ExportedChunk>,
}

impl Export {
    /// What the file says the Worker should report after the import.
    pub fn expected_report(&self) -> ImportReport {
        ImportReport {
            users: self.accounts.users.len() as u64,
            invites: self.accounts.invites.len() as u64,
            devices: self.accounts.devices.len() as u64,
            namespaces: self
                .namespaces
                .iter()
                .map(|ns| NamespaceReport {
                    id: ns.id,
                    seq: ns.seq,
                    usage_bytes: ns.usage_bytes,
                    entries: ns.entries.len() as u64,
                    revisions: ns.revisions.len() as u64,
                    chunks: ns.chunks.len() as u64,
                })
                .collect(),
        }
    }
}
