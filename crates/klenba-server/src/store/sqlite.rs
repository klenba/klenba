//! The SQLite backend: WAL mode, full fsync on commit, one writer at a time.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::DeviceId;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteRow,
    SqliteSynchronous,
};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::blob::BlobName;

use super::{
    DeviceRow, EntryRow, InviteRow, RevisionRow, Store, StoreError, StoreResult, StoreTx, UserRow,
    UserSummary,
};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError::new(e)
    }
}

impl From<sqlx::migrate::MigrateError> for StoreError {
    fn from(e: sqlx::migrate::MigrateError) -> Self {
        StoreError::new(e)
    }
}

#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    /// Serializes writers within this process, so they queue here rather than spinning on
    /// SQLite's busy handler. `BEGIN IMMEDIATE` serializes against other processes.
    write_lock: Arc<Mutex<()>>,
}

impl SqliteStore {
    /// Opens the database at `path`, creating the file only if `create` is set.
    pub async fn open(path: &Path, create: bool) -> StoreResult<SqliteStore> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(create)
            .journal_mode(SqliteJournalMode::Wal)
            // Acknowledged commits must survive a power cut.
            .synchronous(SqliteSynchronous::Full)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(30));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;
        Ok(SqliteStore {
            pool,
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Applies any migrations the database does not have yet.
    pub async fn migrate(&self) -> StoreResult<()> {
        let _guard = self.write_lock.lock().await;
        MIGRATOR.run(&self.pool).await.map_err(|e| {
            if e.to_string().contains("revision_history_matches_entries") {
                StoreError::new(
                    "cannot upgrade the database: its revision history does not match its \
                     entries, so revisions cannot be numbered in commit order; the database \
                     is unchanged",
                )
            } else {
                e.into()
            }
        })
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

impl Store for SqliteStore {
    type Tx = SqliteTx;

    async fn begin_read(&self) -> StoreResult<SqliteTx> {
        Ok(SqliteTx {
            tx: Some(self.pool.begin().await?),
            _guard: None,
        })
    }

    async fn begin_write(&self, _namespace: Option<NamespaceId>) -> StoreResult<SqliteTx> {
        // SQLite has one writer, so every write is serialized with every other.
        let guard = self.write_lock.clone().lock_owned().await;
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Ok(SqliteTx {
            tx: Some(tx),
            _guard: Some(guard),
        })
    }
}

pub struct SqliteTx {
    tx: Option<Transaction<'static, Sqlite>>,
    /// Held until the transaction is dropped, including after commit (contract 2).
    _guard: Option<OwnedMutexGuard<()>>,
}

impl SqliteTx {
    fn conn(&mut self) -> StoreResult<&mut SqliteConnection> {
        match self.tx.as_mut() {
            Some(tx) => Ok(&mut **tx),
            None => Err(StoreError::new("transaction already committed")),
        }
    }
}

fn blob<const N: usize>(row: &SqliteRow, column: &str) -> StoreResult<[u8; N]> {
    let bytes: Vec<u8> = row.try_get(column)?;
    bytes
        .try_into()
        .map_err(|_| StoreError::new(format!("column {column} is not {N} bytes")))
}

fn opt_blob<const N: usize>(row: &SqliteRow, column: &str) -> StoreResult<Option<[u8; N]>> {
    let bytes: Option<Vec<u8>> = row.try_get(column)?;
    bytes
        .map(|b| {
            b.try_into()
                .map_err(|_| StoreError::new(format!("column {column} has the wrong size")))
        })
        .transpose()
}

fn uint(row: &SqliteRow, column: &str) -> StoreResult<u64> {
    let value: i64 = row.try_get(column)?;
    u64::try_from(value).map_err(|_| StoreError::new(format!("column {column} is negative")))
}

fn to_i64(value: u64) -> StoreResult<i64> {
    i64::try_from(value).map_err(|_| StoreError::new("value too large for the database"))
}

fn kind_str(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
    }
}

fn kind(row: &SqliteRow) -> StoreResult<EntryKind> {
    let text: String = row.try_get("kind")?;
    match text.as_str() {
        "file" => Ok(EntryKind::File),
        "dir" => Ok(EntryKind::Dir),
        other => Err(StoreError::new(format!("unknown kind {other}"))),
    }
}

fn user_row(row: &SqliteRow) -> StoreResult<UserRow> {
    Ok(UserRow {
        id: UserId::from_bytes(blob(row, "id")?),
        username: row.try_get("username")?,
        disabled: row.try_get("disabled")?,
        quota_bytes: row
            .try_get::<Option<i64>, _>("quota_bytes")?
            .map(|q| q.max(0) as u64),
        created_at: row.try_get("created_at")?,
        password_verifier: blob(row, "password_verifier")?,
        recovery_verifier: blob(row, "recovery_verifier")?,
        bundle: row.try_get("bundle")?,
        bundle_rev: uint(row, "bundle_rev")?,
    })
}

fn invite_row(row: &SqliteRow) -> StoreResult<InviteRow> {
    Ok(InviteRow {
        code_hash: blob(row, "code_hash")?,
        username: row.try_get("username")?,
        user_id: UserId::from_bytes(blob(row, "user_id")?),
        namespace_id: NamespaceId::from_bytes(blob(row, "namespace_id")?),
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
        used_at: row.try_get("used_at")?,
    })
}

fn device_row(row: &SqliteRow) -> StoreResult<DeviceRow> {
    Ok(DeviceRow {
        id: DeviceId::from_bytes(blob(row, "id")?),
        user_id: UserId::from_bytes(blob(row, "user_id")?),
        name: row.try_get("name")?,
        token_hash: blob(row, "token_hash")?,
        created_at: row.try_get("created_at")?,
        last_seen_at: row.try_get("last_seen_at")?,
    })
}

fn entry_row(row: &SqliteRow) -> StoreResult<EntryRow> {
    Ok(EntryRow {
        entry_id: EntryId::from_bytes(blob(row, "entry_id")?),
        parent_id: EntryId::from_bytes(blob(row, "parent_id")?),
        kind: kind(row)?,
        name_tag: NameTag::from_bytes(blob(row, "name_tag")?),
        rev: uint(row, "rev")?,
        deleted: row.try_get("deleted")?,
        seq: uint(row, "seq")?,
    })
}

const USER_COLUMNS: &str = "id, username, disabled, quota_bytes, created_at, password_verifier, \
                            recovery_verifier, bundle, bundle_rev";
const ENTRY_COLUMNS: &str = "entry_id, parent_id, kind, name_tag, rev, deleted, seq";

/// The columns `revision_row` reads. Named, not `*`, so a connection that prepared the
/// query before a migration added a column still reads the right ones.
const REVISION_COLUMNS: &str = "entry_id, rev, seq, parent_id, kind, name_tag, deleted, \
                                encrypted_metadata, device_id, created_at";

fn revision_row(row: &SqliteRow, chunks: Vec<ChunkRef>) -> StoreResult<RevisionRow> {
    Ok(RevisionRow {
        entry_id: EntryId::from_bytes(blob(row, "entry_id")?),
        rev: uint(row, "rev")?,
        seq: uint(row, "seq")?,
        parent_id: EntryId::from_bytes(blob(row, "parent_id")?),
        kind: kind(row)?,
        name_tag: NameTag::from_bytes(blob(row, "name_tag")?),
        deleted: row.try_get("deleted")?,
        encrypted_metadata: row.try_get("encrypted_metadata")?,
        device_id: opt_blob(row, "device_id")?.map(DeviceId::from_bytes),
        created_at: row.try_get("created_at")?,
        chunks,
    })
}

fn chunk_ref(row: &SqliteRow) -> StoreResult<ChunkRef> {
    Ok(ChunkRef {
        id: ChunkId::from_bytes(blob(row, "chunk_id")?),
        encrypted_len: u32::try_from(uint(row, "encrypted_len")?)
            .map_err(|_| StoreError::new("chunk length out of range"))?,
    })
}

impl StoreTx for SqliteTx {
    async fn commit(&mut self) -> StoreResult<()> {
        match self.tx.take() {
            Some(tx) => Ok(tx.commit().await?),
            None => Err(StoreError::new("transaction already committed")),
        }
    }

    async fn ping(&mut self) -> StoreResult<()> {
        sqlx::query("SELECT 1").execute(self.conn()?).await?;
        Ok(())
    }

    async fn insert_invite(&mut self, invite: &InviteRow) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO invites (code_hash, username, user_id, namespace_id, created_at, \
             expires_at, used_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&invite.code_hash[..])
        .bind(&invite.username)
        .bind(&invite.user_id.as_bytes()[..])
        .bind(&invite.namespace_id.as_bytes()[..])
        .bind(invite.created_at)
        .bind(invite.expires_at)
        .bind(invite.used_at)
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn invite(&mut self, code_hash: &[u8; 32]) -> StoreResult<Option<InviteRow>> {
        sqlx::query("SELECT * FROM invites WHERE code_hash = ?")
            .bind(&code_hash[..])
            .fetch_optional(self.conn()?)
            .await?
            .map(|row| invite_row(&row))
            .transpose()
    }

    async fn mark_invite_used(&mut self, code_hash: &[u8; 32], at: i64) -> StoreResult<()> {
        sqlx::query("UPDATE invites SET used_at = ? WHERE code_hash = ?")
            .bind(at)
            .bind(&code_hash[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn username_reserved(&mut self, username: &str, now: i64) -> StoreResult<bool> {
        let row = sqlx::query(
            "SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1) \
                 OR EXISTS (SELECT 1 FROM invites WHERE username = ?1 AND used_at IS NULL \
                            AND expires_at > ?2) AS reserved",
        )
        .bind(username)
        .bind(now)
        .fetch_one(self.conn()?)
        .await?;
        Ok(row.try_get("reserved")?)
    }

    async fn insert_user(&mut self, user: &UserRow) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO users (id, username, disabled, quota_bytes, created_at, \
             password_verifier, recovery_verifier, bundle, bundle_rev) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&user.id.as_bytes()[..])
        .bind(&user.username)
        .bind(user.disabled)
        .bind(user.quota_bytes.map(to_i64).transpose()?)
        .bind(user.created_at)
        .bind(&user.password_verifier[..])
        .bind(&user.recovery_verifier[..])
        .bind(&user.bundle)
        .bind(to_i64(user.bundle_rev)?)
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn user(&mut self, id: UserId) -> StoreResult<Option<UserRow>> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {USER_COLUMNS} FROM users WHERE id = ?"
        )))
        .bind(&id.as_bytes()[..])
        .fetch_optional(self.conn()?)
        .await?
        .map(|row| user_row(&row))
        .transpose()
    }

    async fn user_by_username(&mut self, username: &str) -> StoreResult<Option<UserRow>> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {USER_COLUMNS} FROM users WHERE username = ?"
        )))
        .bind(username)
        .fetch_optional(self.conn()?)
        .await?
        .map(|row| user_row(&row))
        .transpose()
    }

    async fn update_bundle(
        &mut self,
        user: UserId,
        bundle: &[u8],
        bundle_rev: u64,
        password_verifier: Option<[u8; 32]>,
        recovery_verifier: Option<[u8; 32]>,
    ) -> StoreResult<()> {
        sqlx::query(
            "UPDATE users SET bundle = ?, bundle_rev = ?, \
             password_verifier = COALESCE(?, password_verifier), \
             recovery_verifier = COALESCE(?, recovery_verifier) WHERE id = ?",
        )
        .bind(bundle)
        .bind(to_i64(bundle_rev)?)
        .bind(password_verifier.map(|v| v.to_vec()))
        .bind(recovery_verifier.map(|v| v.to_vec()))
        .bind(&user.as_bytes()[..])
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn set_disabled(&mut self, username: &str, disabled: bool) -> StoreResult<bool> {
        let result = sqlx::query("UPDATE users SET disabled = ? WHERE username = ?")
            .bind(disabled)
            .bind(username)
            .execute(self.conn()?)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn set_quota(&mut self, username: &str, quota_bytes: Option<u64>) -> StoreResult<bool> {
        let result = sqlx::query("UPDATE users SET quota_bytes = ? WHERE username = ?")
            .bind(quota_bytes.map(to_i64).transpose()?)
            .bind(username)
            .execute(self.conn()?)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn user_summaries(&mut self) -> StoreResult<Vec<UserSummary>> {
        let rows = sqlx::query(
            "SELECT u.username, u.disabled, u.quota_bytes, \
                (SELECT COALESCE(SUM(n.usage_bytes), 0) FROM namespaces n \
                 WHERE n.owner_user_id = u.id) AS usage_bytes, \
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS devices \
             FROM users u ORDER BY u.username",
        )
        .fetch_all(self.conn()?)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(UserSummary {
                    username: row.try_get("username")?,
                    disabled: row.try_get("disabled")?,
                    usage_bytes: uint(row, "usage_bytes")?,
                    quota_bytes: row
                        .try_get::<Option<i64>, _>("quota_bytes")?
                        .map(|q| q.max(0) as u64),
                    devices: uint(row, "devices")?,
                })
            })
            .collect()
    }

    async fn insert_namespace(&mut self, namespace: NamespaceId, owner: UserId) -> StoreResult<()> {
        sqlx::query("INSERT INTO namespaces (id, owner_user_id) VALUES (?, ?)")
            .bind(&namespace.as_bytes()[..])
            .bind(&owner.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn insert_mount(
        &mut self,
        user: UserId,
        namespace: NamespaceId,
        path: &str,
    ) -> StoreResult<()> {
        sqlx::query("INSERT INTO mounts (user_id, namespace_id, path) VALUES (?, ?, ?)")
            .bind(&user.as_bytes()[..])
            .bind(&namespace.as_bytes()[..])
            .bind(path)
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn mounts(&mut self, user: UserId) -> StoreResult<Vec<(NamespaceId, String)>> {
        let rows =
            sqlx::query("SELECT namespace_id, path FROM mounts WHERE user_id = ? ORDER BY path")
                .bind(&user.as_bytes()[..])
                .fetch_all(self.conn()?)
                .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    NamespaceId::from_bytes(blob(row, "namespace_id")?),
                    row.try_get("path")?,
                ))
            })
            .collect()
    }

    async fn namespaces(&mut self) -> StoreResult<Vec<NamespaceId>> {
        let rows = sqlx::query("SELECT id FROM namespaces")
            .fetch_all(self.conn()?)
            .await?;
        rows.iter()
            .map(|row| Ok(NamespaceId::from_bytes(blob(row, "id")?)))
            .collect()
    }

    async fn insert_device(&mut self, device: &DeviceRow) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO devices (id, user_id, name, token_hash, created_at, last_seen_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&device.id.as_bytes()[..])
        .bind(&device.user_id.as_bytes()[..])
        .bind(&device.name)
        .bind(&device.token_hash[..])
        .bind(device.created_at)
        .bind(device.last_seen_at)
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn device_by_token(&mut self, token_hash: &[u8; 32]) -> StoreResult<Option<DeviceRow>> {
        sqlx::query("SELECT * FROM devices WHERE token_hash = ?")
            .bind(&token_hash[..])
            .fetch_optional(self.conn()?)
            .await?
            .map(|row| device_row(&row))
            .transpose()
    }

    async fn devices(&mut self, user: UserId) -> StoreResult<Vec<DeviceRow>> {
        let rows = sqlx::query("SELECT * FROM devices WHERE user_id = ? ORDER BY created_at, id")
            .bind(&user.as_bytes()[..])
            .fetch_all(self.conn()?)
            .await?;
        rows.iter().map(device_row).collect()
    }

    async fn delete_device(&mut self, user: UserId, device: DeviceId) -> StoreResult<bool> {
        let result = sqlx::query("DELETE FROM devices WHERE id = ? AND user_id = ?")
            .bind(&device.as_bytes()[..])
            .bind(&user.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn touch_device(&mut self, device: DeviceId, at: i64) -> StoreResult<()> {
        sqlx::query("UPDATE devices SET last_seen_at = ? WHERE id = ?")
            .bind(at)
            .bind(&device.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn entry(
        &mut self,
        namespace: NamespaceId,
        entry: EntryId,
    ) -> StoreResult<Option<EntryRow>> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ENTRY_COLUMNS} FROM entries WHERE namespace_id = ? AND entry_id = ?"
        )))
        .bind(&namespace.as_bytes()[..])
        .bind(&entry.as_bytes()[..])
        .fetch_optional(self.conn()?)
        .await?
        .map(|row| entry_row(&row))
        .transpose()
    }

    async fn revision(
        &mut self,
        namespace: NamespaceId,
        entry: EntryId,
        rev: u64,
    ) -> StoreResult<Option<RevisionRow>> {
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {REVISION_COLUMNS} FROM revisions \
             WHERE namespace_id = ? AND entry_id = ? AND rev = ?"
        )))
        .bind(&namespace.as_bytes()[..])
        .bind(&entry.as_bytes()[..])
        .bind(to_i64(rev)?)
        .fetch_optional(self.conn()?)
        .await?
        else {
            return Ok(None);
        };
        let chunk_rows = sqlx::query(
            "SELECT chunk_id, encrypted_len FROM revision_chunks \
             WHERE namespace_id = ? AND entry_id = ? AND rev = ? ORDER BY position",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(&entry.as_bytes()[..])
        .bind(to_i64(rev)?)
        .fetch_all(self.conn()?)
        .await?;
        let chunks = chunk_rows
            .iter()
            .map(chunk_ref)
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(Some(revision_row(&row, chunks)?))
    }

    async fn live_child_exists(
        &mut self,
        namespace: NamespaceId,
        parent: EntryId,
    ) -> StoreResult<bool> {
        let row = sqlx::query(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE namespace_id = ? AND parent_id = ? \
             AND deleted = 0) AS found",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(&parent.as_bytes()[..])
        .fetch_one(self.conn()?)
        .await?;
        Ok(row.try_get("found")?)
    }

    async fn name_tag_taken(
        &mut self,
        namespace: NamespaceId,
        parent: EntryId,
        name_tag: NameTag,
        except: Option<EntryId>,
    ) -> StoreResult<bool> {
        let row = sqlx::query(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE namespace_id = ?1 AND parent_id = ?2 \
             AND name_tag = ?3 AND deleted = 0 AND (?4 IS NULL OR entry_id != ?4)) AS found",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(&parent.as_bytes()[..])
        .bind(&name_tag.as_bytes()[..])
        .bind(except.map(|e| e.as_bytes().to_vec()))
        .fetch_one(self.conn()?)
        .await?;
        Ok(row.try_get("found")?)
    }

    async fn next_seq(&mut self, namespace: NamespaceId) -> StoreResult<u64> {
        let row = sqlx::query("UPDATE namespaces SET seq = seq + 1 WHERE id = ? RETURNING seq")
            .bind(&namespace.as_bytes()[..])
            .fetch_one(self.conn()?)
            .await?;
        uint(&row, "seq")
    }

    async fn seq(&mut self, namespace: NamespaceId) -> StoreResult<Option<u64>> {
        sqlx::query("SELECT seq FROM namespaces WHERE id = ?")
            .bind(&namespace.as_bytes()[..])
            .fetch_optional(self.conn()?)
            .await?
            .map(|row| uint(&row, "seq"))
            .transpose()
    }

    async fn put_entry(&mut self, namespace: NamespaceId, entry: &EntryRow) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO entries (namespace_id, entry_id, parent_id, kind, name_tag, rev, deleted, seq) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (namespace_id, entry_id) DO UPDATE SET parent_id = excluded.parent_id, \
             kind = excluded.kind, name_tag = excluded.name_tag, rev = excluded.rev, \
             deleted = excluded.deleted, seq = excluded.seq",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(&entry.entry_id.as_bytes()[..])
        .bind(&entry.parent_id.as_bytes()[..])
        .bind(kind_str(entry.kind))
        .bind(&entry.name_tag.as_bytes()[..])
        .bind(to_i64(entry.rev)?)
        .bind(entry.deleted)
        .bind(to_i64(entry.seq)?)
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn insert_revision(
        &mut self,
        namespace: NamespaceId,
        revision: &RevisionRow,
    ) -> StoreResult<()> {
        let ns = namespace.as_bytes().to_vec();
        let entry = revision.entry_id.as_bytes().to_vec();
        let rev = to_i64(revision.rev)?;
        sqlx::query(
            "INSERT INTO revisions (namespace_id, entry_id, rev, seq, parent_id, kind, name_tag, \
             deleted, encrypted_metadata, device_id, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&ns)
        .bind(&entry)
        .bind(rev)
        .bind(to_i64(revision.seq)?)
        .bind(&revision.parent_id.as_bytes()[..])
        .bind(kind_str(revision.kind))
        .bind(&revision.name_tag.as_bytes()[..])
        .bind(revision.deleted)
        .bind(&revision.encrypted_metadata)
        .bind(revision.device_id.map(|d| d.as_bytes().to_vec()))
        .bind(revision.created_at)
        .execute(self.conn()?)
        .await?;
        for (position, chunk) in revision.chunks.iter().enumerate() {
            sqlx::query(
                "INSERT INTO revision_chunks (namespace_id, entry_id, rev, position, chunk_id, \
                 encrypted_len) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&ns)
            .bind(&entry)
            .bind(rev)
            .bind(position as i64)
            .bind(&chunk.id.as_bytes()[..])
            .bind(i64::from(chunk.encrypted_len))
            .execute(self.conn()?)
            .await?;
            sqlx::query("UPDATE chunks SET referenced = 1 WHERE namespace_id = ? AND chunk_id = ?")
                .bind(&ns)
                .bind(&chunk.id.as_bytes()[..])
                .execute(self.conn()?)
                .await?;
        }
        Ok(())
    }

    async fn changed_entries(
        &mut self,
        namespace: NamespaceId,
        since: u64,
        limit: u32,
    ) -> StoreResult<Vec<EntryRow>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ENTRY_COLUMNS} FROM entries WHERE namespace_id = ? AND seq > ? \
             ORDER BY seq LIMIT ?"
        )))
        .bind(&namespace.as_bytes()[..])
        .bind(to_i64(since)?)
        .bind(i64::from(limit))
        .fetch_all(self.conn()?)
        .await?;
        rows.iter().map(entry_row).collect()
    }

    async fn revisions_since(
        &mut self,
        namespace: NamespaceId,
        since: u64,
        limit: u32,
    ) -> StoreResult<Vec<RevisionRow>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {REVISION_COLUMNS} FROM revisions WHERE namespace_id = ? AND seq > ? \
             ORDER BY seq LIMIT ?"
        )))
        .bind(&namespace.as_bytes()[..])
        .bind(to_i64(since)?)
        .bind(i64::from(limit))
        .fetch_all(self.conn()?)
        .await?;
        let Some(last) = rows.last() else {
            return Ok(Vec::new());
        };
        // The page's chunks in one query, grouped by the revision's sequence value.
        let chunk_rows = sqlx::query(
            "SELECT r.seq, c.chunk_id, c.encrypted_len FROM revision_chunks c \
             JOIN revisions r ON r.namespace_id = c.namespace_id AND r.entry_id = c.entry_id \
             AND r.rev = c.rev \
             WHERE r.namespace_id = ? AND r.seq > ? AND r.seq <= ? ORDER BY r.seq, c.position",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(to_i64(since)?)
        .bind(to_i64(uint(last, "seq")?)?)
        .fetch_all(self.conn()?)
        .await?;
        let mut chunks: HashMap<u64, Vec<ChunkRef>> = HashMap::new();
        for row in &chunk_rows {
            chunks
                .entry(uint(row, "seq")?)
                .or_default()
                .push(chunk_ref(row)?);
        }
        rows.iter()
            .map(|row| revision_row(row, chunks.remove(&uint(row, "seq")?).unwrap_or_default()))
            .collect()
    }

    async fn chunk_sizes(
        &mut self,
        namespace: NamespaceId,
        ids: &[ChunkId],
    ) -> StoreResult<HashMap<ChunkId, u64>> {
        let mut sizes = HashMap::new();
        for id in ids {
            if sizes.contains_key(id) {
                continue;
            }
            let row =
                sqlx::query("SELECT size FROM chunks WHERE namespace_id = ? AND chunk_id = ?")
                    .bind(&namespace.as_bytes()[..])
                    .bind(&id.as_bytes()[..])
                    .fetch_optional(self.conn()?)
                    .await?;
            if let Some(row) = row {
                sizes.insert(*id, uint(&row, "size")?);
            }
        }
        Ok(sizes)
    }

    async fn chunk_name(
        &mut self,
        namespace: NamespaceId,
        id: ChunkId,
    ) -> StoreResult<Option<BlobName>> {
        let row =
            sqlx::query("SELECT blob_name FROM chunks WHERE namespace_id = ? AND chunk_id = ?")
                .bind(&namespace.as_bytes()[..])
                .bind(&id.as_bytes()[..])
                .fetch_optional(self.conn()?)
                .await?;
        row.map(|r| Ok(BlobName::from_db(r.try_get("blob_name")?)))
            .transpose()
    }

    async fn insert_chunk(
        &mut self,
        namespace: NamespaceId,
        id: ChunkId,
        size: u64,
        created_at: i64,
        name: &BlobName,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO chunks (namespace_id, chunk_id, size, created_at, blob_name) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(&id.as_bytes()[..])
        .bind(to_i64(size)?)
        .bind(created_at)
        .bind(name.as_db())
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn delete_chunk(&mut self, namespace: NamespaceId, id: ChunkId) -> StoreResult<()> {
        sqlx::query("DELETE FROM chunks WHERE namespace_id = ? AND chunk_id = ?")
            .bind(&namespace.as_bytes()[..])
            .bind(&id.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn unreferenced_chunks(
        &mut self,
        namespace: NamespaceId,
        created_before: i64,
    ) -> StoreResult<Vec<(ChunkId, u64, BlobName)>> {
        let rows = sqlx::query(
            "SELECT chunk_id, size, blob_name FROM chunks WHERE namespace_id = ? \
             AND referenced = 0 AND created_at < ?",
        )
        .bind(&namespace.as_bytes()[..])
        .bind(created_before)
        .fetch_all(self.conn()?)
        .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    ChunkId::from_bytes(blob(row, "chunk_id")?),
                    uint(row, "size")?,
                    BlobName::from_db(row.try_get("blob_name")?),
                ))
            })
            .collect()
    }

    async fn has_chunks(&mut self) -> StoreResult<bool> {
        let row = sqlx::query("SELECT EXISTS (SELECT 1 FROM chunks) AS found")
            .fetch_one(self.conn()?)
            .await?;
        Ok(row.try_get("found")?)
    }

    async fn chunks_after(
        &mut self,
        after: Option<(NamespaceId, ChunkId)>,
        limit: u32,
    ) -> StoreResult<Vec<(NamespaceId, ChunkId, u64, BlobName)>> {
        let (ns, id) = after.map_or((Vec::new(), Vec::new()), |(ns, id)| {
            (ns.as_bytes().to_vec(), id.as_bytes().to_vec())
        });
        let rows = sqlx::query(
            "SELECT namespace_id, chunk_id, size, blob_name FROM chunks \
             WHERE (namespace_id, chunk_id) > (?, ?) ORDER BY namespace_id, chunk_id LIMIT ?",
        )
        .bind(ns)
        .bind(id)
        .bind(i64::from(limit))
        .fetch_all(self.conn()?)
        .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    NamespaceId::from_bytes(blob(row, "namespace_id")?),
                    ChunkId::from_bytes(blob(row, "chunk_id")?),
                    uint(row, "size")?,
                    BlobName::from_db(row.try_get("blob_name")?),
                ))
            })
            .collect()
    }

    async fn set_every_chunk_name(&mut self, name: &BlobName) -> StoreResult<()> {
        sqlx::query("UPDATE chunks SET blob_name = ?")
            .bind(name.as_db())
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn server_meta(&mut self, key: &str) -> StoreResult<Option<String>> {
        let row = sqlx::query("SELECT value FROM server_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(self.conn()?)
            .await?;
        row.map(|r| Ok(r.try_get("value")?)).transpose()
    }

    async fn set_server_meta(&mut self, key: &str, value: &str) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO server_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(self.conn()?)
        .await?;
        Ok(())
    }

    async fn add_usage(&mut self, namespace: NamespaceId, delta: i64) -> StoreResult<()> {
        sqlx::query("UPDATE namespaces SET usage_bytes = MAX(0, usage_bytes + ?) WHERE id = ?")
            .bind(delta)
            .bind(&namespace.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn user_usage(&mut self, user: UserId) -> StoreResult<u64> {
        let row = sqlx::query(
            "SELECT COALESCE(SUM(usage_bytes), 0) AS usage FROM namespaces WHERE owner_user_id = ?",
        )
        .bind(&user.as_bytes()[..])
        .fetch_one(self.conn()?)
        .await?;
        uint(&row, "usage")
    }

    async fn namespace_owner(&mut self, namespace: NamespaceId) -> StoreResult<Option<UserId>> {
        sqlx::query("SELECT owner_user_id FROM namespaces WHERE id = ?")
            .bind(&namespace.as_bytes()[..])
            .fetch_optional(self.conn()?)
            .await?
            .map(|row| Ok(UserId::from_bytes(blob(&row, "owner_user_id")?)))
            .transpose()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A migrated store in a temporary directory, kept alive by the returned guard.
    pub(crate) async fn temp_store() -> (SqliteStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("klenba.db"), true)
            .await
            .unwrap();
        store.migrate().await.unwrap();
        (store, dir)
    }

    fn user(n: u8) -> UserRow {
        UserRow {
            id: UserId::from_bytes([n; 16]),
            username: format!("user{n}"),
            disabled: false,
            quota_bytes: None,
            created_at: 100,
            password_verifier: [1; 32],
            recovery_verifier: [2; 32],
            bundle: vec![9, 9],
            bundle_rev: 1,
        }
    }

    async fn with_namespace(store: &SqliteStore) -> (UserId, NamespaceId) {
        let u = user(1);
        let ns = NamespaceId::from_bytes([7; 16]);
        let mut tx = store.begin_write(None).await.unwrap();
        tx.insert_user(&u).await.unwrap();
        tx.insert_namespace(ns, u.id).await.unwrap();
        tx.insert_mount(u.id, ns, "/").await.unwrap();
        tx.commit().await.unwrap();
        (u.id, ns)
    }

    fn entry(id: u8, parent: EntryId, tag: u8, seq: u64) -> EntryRow {
        EntryRow {
            entry_id: EntryId::from_bytes([id; 16]),
            parent_id: parent,
            kind: EntryKind::Dir,
            name_tag: NameTag::from_bytes([tag; 32]),
            rev: 1,
            deleted: false,
            seq,
        }
    }

    /// A database with only the first migration: revisions without sequence values.
    async fn store_before_revision_seq() -> (SqliteStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("klenba.db"), true)
            .await
            .unwrap();
        MIGRATOR.run_to(1, &store.pool).await.unwrap();
        (store, dir)
    }

    /// One operation as the first schema's commit code made it: the next sequence value
    /// on the entry, and a revision row without one.
    async fn old_commit(store: &SqliteStore, ns: NamespaceId, id: u8, rev: u64, deleted: bool) {
        let mut tx = store.begin_write(Some(ns)).await.unwrap();
        let seq = tx.next_seq(ns).await.unwrap();
        let row = EntryRow {
            entry_id: EntryId::from_bytes([id; 16]),
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: NameTag::from_bytes([id; 32]),
            rev,
            deleted,
            seq,
        };
        tx.put_entry(ns, &row).await.unwrap();
        sqlx::query(
            "INSERT INTO revisions (namespace_id, entry_id, rev, parent_id, kind, name_tag, \
             deleted, encrypted_metadata, device_id, created_at) \
             VALUES (?, ?, ?, ?, 'file', ?, ?, x'01', NULL, 10)",
        )
        .bind(&ns.as_bytes()[..])
        .bind(&[id; 16][..])
        .bind(rev as i64)
        .bind(&EntryId::ROOT.as_bytes()[..])
        .bind(&[id; 32][..])
        .bind(deleted)
        .execute(tx.conn().unwrap())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// Two namespaces with interleaved history: creates, an update and a deletion.
    async fn old_history(store: &SqliteStore) -> (NamespaceId, NamespaceId) {
        let (_, a) = with_namespace(store).await;
        let b = NamespaceId::from_bytes([8; 16]);
        let mut tx = store.begin_write(None).await.unwrap();
        tx.insert_user(&user(2)).await.unwrap();
        tx.insert_namespace(b, user(2).id).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        old_commit(store, a, 1, 1, false).await;
        old_commit(store, b, 3, 1, false).await;
        old_commit(store, a, 2, 1, false).await;
        old_commit(store, a, 1, 2, false).await;
        old_commit(store, b, 3, 2, false).await;
        old_commit(store, a, 2, 2, true).await;
        (a, b)
    }

    #[tokio::test]
    async fn upgrading_numbers_existing_revisions_in_commit_order() {
        let (store, _dir) = store_before_revision_seq().await;
        let (a, b) = old_history(&store).await;
        store.migrate().await.unwrap();

        let mut tx = store.begin_read().await.unwrap();
        let seq = |r: Option<RevisionRow>| r.unwrap().seq;
        for (ns, id, rev, expected) in [
            (a, 1, 1, 1),
            (a, 2, 1, 2),
            (a, 1, 2, 3),
            (a, 2, 2, 4),
            (b, 3, 1, 1),
            (b, 3, 2, 2),
        ] {
            let revision = tx.revision(ns, EntryId::from_bytes([id; 16]), rev).await;
            assert_eq!(seq(revision.unwrap()), expected, "entry {id} rev {rev}");
        }
        // The changes feed is as it was.
        let changed = tx.changed_entries(a, 0, 10).await.unwrap();
        assert_eq!(
            changed.iter().map(|e| (e.rev, e.seq)).collect::<Vec<_>>(),
            vec![(2, 3), (2, 4)]
        );
        drop(tx);

        // New commits carry on from the counter.
        let mut tx = store.begin_write(Some(a)).await.unwrap();
        assert_eq!(tx.next_seq(a).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn an_inconsistent_history_is_not_upgraded() {
        let (store, _dir) = store_before_revision_seq().await;
        let (a, _) = old_history(&store).await;
        sqlx::query("UPDATE entries SET seq = 99 WHERE namespace_id = ? AND entry_id = ?")
            .bind(&a.as_bytes()[..])
            .bind(&[1u8; 16][..])
            .execute(&store.pool)
            .await
            .unwrap();

        let err = store.migrate().await.unwrap_err();
        assert!(
            err.to_string().contains("revision history does not match"),
            "{err}"
        );
        // Unchanged: still at the first migration, with no sequence column.
        let applied: i64 = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(applied, 1);
        let columns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('revisions') WHERE name = 'seq'",
        )
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(columns, 0);
    }

    #[tokio::test]
    async fn chunks_from_before_names_keep_their_old_paths() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("klenba.db"), true)
            .await
            .unwrap();
        MIGRATOR.run_to(2, &store.pool).await.unwrap();
        let (_, ns) = with_namespace(&store).await;
        let chunk = ChunkId::from_bytes([3; 32]);
        sqlx::query(
            "INSERT INTO chunks (namespace_id, chunk_id, size, created_at) VALUES (?, ?, 5, 1)",
        )
        .bind(&ns.as_bytes()[..])
        .bind(&chunk.as_bytes()[..])
        .execute(&store.pool)
        .await
        .unwrap();
        store.migrate().await.unwrap();

        let mut tx = store.begin_write(None).await.unwrap();
        assert_eq!(tx.chunk_name(ns, chunk).await.unwrap(), Some(BlobName::Old));
        assert_eq!(
            tx.server_meta("chunk_store").await.unwrap().as_deref(),
            Some("disk"),
            "every chunk so far is on disk"
        );
        tx.set_server_meta("chunk_store", "s3:https://e.example/b")
            .await
            .unwrap();
        assert_eq!(
            tx.server_meta("chunk_store").await.unwrap().as_deref(),
            Some("s3:https://e.example/b")
        );
        assert_eq!(tx.server_meta("nothing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn migrates_a_fresh_database_and_reopens() {
        let (store, dir) = temp_store().await;
        store.migrate().await.unwrap();
        store.close().await;
        let reopened = SqliteStore::open(&dir.path().join("klenba.db"), false)
            .await
            .unwrap();
        reopened.migrate().await.unwrap();
        reopened.begin_read().await.unwrap().ping().await.unwrap();
        assert!(
            SqliteStore::open(&dir.path().join("missing.db"), false)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn live_name_tags_are_unique_per_folder_in_the_database_itself() {
        let (store, _dir) = temp_store().await;
        let (_, ns) = with_namespace(&store).await;
        let mut tx = store.begin_write(Some(ns)).await.unwrap();
        tx.put_entry(ns, &entry(1, EntryId::ROOT, 5, 1))
            .await
            .unwrap();
        assert!(
            tx.put_entry(ns, &entry(2, EntryId::ROOT, 5, 2))
                .await
                .is_err()
        );
        drop(tx);
        // A deleted entry does not hold its name, and other folders are separate.
        let mut tx = store.begin_write(Some(ns)).await.unwrap();
        let mut gone = entry(1, EntryId::ROOT, 5, 1);
        gone.deleted = true;
        tx.put_entry(ns, &gone).await.unwrap();
        tx.put_entry(ns, &entry(2, EntryId::ROOT, 5, 2))
            .await
            .unwrap();
        tx.put_entry(ns, &entry(3, EntryId::from_bytes([2; 16]), 5, 3))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn users_invites_and_devices() {
        let (store, _dir) = temp_store().await;
        let mut tx = store.begin_write(None).await.unwrap();
        let invite = InviteRow {
            code_hash: [3; 32],
            username: "bob".into(),
            user_id: UserId::from_bytes([4; 16]),
            namespace_id: NamespaceId::from_bytes([5; 16]),
            created_at: 10,
            expires_at: 20,
            used_at: None,
        };
        tx.insert_invite(&invite).await.unwrap();
        assert_eq!(tx.invite(&[3; 32]).await.unwrap(), Some(invite.clone()));
        assert!(tx.username_reserved("bob", 15).await.unwrap());
        assert!(
            !tx.username_reserved("bob", 25).await.unwrap(),
            "expired invite"
        );
        tx.mark_invite_used(&[3; 32], 16).await.unwrap();
        assert_eq!(
            tx.invite(&[3; 32]).await.unwrap().unwrap().used_at,
            Some(16)
        );
        assert!(
            !tx.username_reserved("bob", 17).await.unwrap(),
            "used invite"
        );

        let u = user(1);
        tx.insert_user(&u).await.unwrap();
        assert!(tx.username_reserved("user1", 0).await.unwrap());
        assert_eq!(tx.user(u.id).await.unwrap(), Some(u.clone()));
        assert_eq!(tx.user_by_username("user1").await.unwrap(), Some(u.clone()));
        assert_eq!(tx.user_by_username("nobody").await.unwrap(), None);

        tx.update_bundle(u.id, &[8], 2, Some([6; 32]), None)
            .await
            .unwrap();
        let updated = tx.user(u.id).await.unwrap().unwrap();
        assert_eq!((updated.bundle, updated.bundle_rev), (vec![8], 2));
        assert_eq!(
            (updated.password_verifier, updated.recovery_verifier),
            ([6; 32], [2; 32])
        );

        assert!(tx.set_disabled("user1", true).await.unwrap());
        assert!(!tx.set_disabled("nobody", true).await.unwrap());
        assert!(tx.set_quota("user1", Some(1000)).await.unwrap());
        let got = tx.user(u.id).await.unwrap().unwrap();
        assert!(got.disabled);
        assert_eq!(got.quota_bytes, Some(1000));

        let device = DeviceRow {
            id: DeviceId::from_bytes([9; 16]),
            user_id: u.id,
            name: "laptop".into(),
            token_hash: [7; 32],
            created_at: 50,
            last_seen_at: 50,
        };
        tx.insert_device(&device).await.unwrap();
        assert_eq!(
            tx.device_by_token(&[7; 32]).await.unwrap(),
            Some(device.clone())
        );
        tx.touch_device(device.id, 60).await.unwrap();
        assert_eq!(tx.devices(u.id).await.unwrap()[0].last_seen_at, 60);
        assert!(
            !tx.delete_device(UserId::from_bytes([2; 16]), device.id)
                .await
                .unwrap()
        );
        assert!(tx.delete_device(u.id, device.id).await.unwrap());
        assert_eq!(tx.device_by_token(&[7; 32]).await.unwrap(), None);
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn namespaces_entries_revisions_and_chunks() {
        let (store, _dir) = temp_store().await;
        let (uid, ns) = with_namespace(&store).await;
        let mut tx = store.begin_write(Some(ns)).await.unwrap();
        assert_eq!(tx.mounts(uid).await.unwrap(), vec![(ns, "/".to_string())]);
        assert_eq!(tx.namespaces().await.unwrap(), vec![ns]);
        assert_eq!(tx.namespace_owner(ns).await.unwrap(), Some(uid));
        assert_eq!(tx.seq(ns).await.unwrap(), Some(0));
        assert_eq!(tx.next_seq(ns).await.unwrap(), 1);
        assert_eq!(tx.next_seq(ns).await.unwrap(), 2);
        assert_eq!(
            tx.seq(NamespaceId::from_bytes([0; 16])).await.unwrap(),
            None
        );

        let chunk = ChunkId::from_bytes([4; 32]);
        let name = BlobName::Suffix("a1".into());
        assert_eq!(tx.chunk_name(ns, chunk).await.unwrap(), None);
        tx.insert_chunk(ns, chunk, 100, 10, &name).await.unwrap();
        assert_eq!(tx.chunk_name(ns, chunk).await.unwrap(), Some(name.clone()));
        assert!(tx.has_chunks().await.unwrap());
        tx.add_usage(ns, 100).await.unwrap();
        assert_eq!(tx.user_usage(uid).await.unwrap(), 100);
        let sizes = tx
            .chunk_sizes(ns, &[chunk, ChunkId::from_bytes([5; 32])])
            .await
            .unwrap();
        assert_eq!(sizes, HashMap::from([(chunk, 100)]));
        assert_eq!(
            tx.unreferenced_chunks(ns, 11).await.unwrap(),
            vec![(chunk, 100, name)]
        );
        assert!(tx.unreferenced_chunks(ns, 10).await.unwrap().is_empty());

        let folder = entry(1, EntryId::ROOT, 1, 1);
        let mut file = entry(2, folder.entry_id, 2, 2);
        file.kind = EntryKind::File;
        tx.put_entry(ns, &folder).await.unwrap();
        tx.put_entry(ns, &file).await.unwrap();
        assert_eq!(
            tx.entry(ns, file.entry_id).await.unwrap(),
            Some(file.clone())
        );
        assert!(tx.live_child_exists(ns, folder.entry_id).await.unwrap());
        assert!(!tx.live_child_exists(ns, file.entry_id).await.unwrap());
        assert!(
            tx.name_tag_taken(ns, folder.entry_id, file.name_tag, None)
                .await
                .unwrap()
        );
        assert!(
            !tx.name_tag_taken(ns, folder.entry_id, file.name_tag, Some(file.entry_id))
                .await
                .unwrap()
        );

        let revision = RevisionRow {
            entry_id: file.entry_id,
            rev: 1,
            seq: file.seq,
            parent_id: folder.entry_id,
            kind: EntryKind::File,
            name_tag: file.name_tag,
            deleted: false,
            encrypted_metadata: vec![1, 2, 3],
            device_id: Some(DeviceId::from_bytes([3; 16])),
            created_at: 20,
            chunks: vec![ChunkRef {
                id: chunk,
                encrypted_len: 100,
            }],
        };
        tx.insert_revision(ns, &revision).await.unwrap();
        assert_eq!(
            tx.revision(ns, file.entry_id, 1).await.unwrap(),
            Some(revision)
        );
        assert!(
            tx.unreferenced_chunks(ns, 1000).await.unwrap().is_empty(),
            "now referenced"
        );

        let changed = tx.changed_entries(ns, 1, 10).await.unwrap();
        assert_eq!(changed, vec![file.clone()]);
        assert_eq!(tx.changed_entries(ns, 0, 1).await.unwrap(), vec![folder]);

        tx.delete_chunk(ns, chunk).await.unwrap();
        tx.add_usage(ns, -100).await.unwrap();
        assert!(tx.chunk_sizes(ns, &[chunk]).await.unwrap().is_empty());
        assert_eq!(tx.user_usage(uid).await.unwrap(), 0);
        tx.commit().await.unwrap();

        let summaries = store
            .begin_read()
            .await
            .unwrap()
            .user_summaries()
            .await
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(
            (summaries[0].username.as_str(), summaries[0].devices),
            ("user1", 0)
        );
    }

    #[tokio::test]
    async fn uncommitted_writes_roll_back() {
        let (store, _dir) = temp_store().await;
        let mut tx = store.begin_write(None).await.unwrap();
        tx.insert_user(&user(1)).await.unwrap();
        drop(tx);
        let mut read = store.begin_read().await.unwrap();
        assert_eq!(read.user_by_username("user1").await.unwrap(), None);
    }
}
