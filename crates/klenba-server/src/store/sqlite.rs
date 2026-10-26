//! The SQLite backend: WAL mode, full fsync on commit, one writer at a time.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::DeviceId;
use klenba_protocol::export::{
    AccountsExport, ExportedChunk, ExportedDevice, ExportedEntry, ExportedInvite, ExportedMount,
    ExportedOwner, ExportedRevision, ExportedUser, NamespaceExport,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteRow,
    SqliteSynchronous,
};
use sqlx::{Connection, Row, Sqlite, SqlitePool, Transaction};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::blob::BlobName;

use super::{
    AccountStore, AccountTx, BATCH, DeviceRow, EntryRow, InviteRow, NamespaceStore, NamespaceTx,
    RevisionRow, StoreError, StoreResult, UserListing, UserRow, json_ids, json_revision_keys,
};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");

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

    /// Writes a complete copy of the database to `path`, as of one read snapshot, beside
    /// any writers. `path` must not exist yet.
    pub async fn copy_to(&self, path: &Path) -> StoreResult<()> {
        let path = path
            .to_str()
            .ok_or_else(|| StoreError::new("the copy's path is not valid UTF-8"))?;
        sqlx::query("VACUUM INTO ?")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Checks that the file at `path` is a sound klenba database: SQLite's quick check
    /// passes and it has the table migrations record themselves in. Only reads it, and
    /// leaves no journal files beside it: nothing else may be writing to it.
    pub async fn check_file(path: &Path) -> StoreResult<()> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .immutable(true)
            .create_if_missing(false);
        let mut conn = SqliteConnection::connect_with(&options).await?;
        let verdict: String = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_one(&mut conn)
            .await?;
        if verdict != "ok" {
            return Err(StoreError::new(format!(
                "the database is damaged: {verdict}"
            )));
        }
        let migrated: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = '_sqlx_migrations')",
        )
        .fetch_one(&mut conn)
        .await?;
        conn.close().await?;
        if !migrated {
            return Err(StoreError::new("it is not a klenba database"));
        }
        Ok(())
    }

    /// A read-only transaction over the whole database.
    pub async fn begin_read(&self) -> StoreResult<SqliteTx> {
        Ok(SqliteTx {
            tx: Some(self.pool.begin().await?),
            _guard: None,
        })
    }

    /// A write transaction over the whole database. SQLite has one writer, so every
    /// write is serialized with every other: more than either contract asks.
    pub async fn begin_write(&self) -> StoreResult<SqliteTx> {
        let guard = self.write_lock.clone().lock_owned().await;
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Ok(SqliteTx {
            tx: Some(tx),
            _guard: Some(guard),
        })
    }
}

impl SqliteStore {
    /// Every account and namespace row, as the move to Cloudflare exports them, read in
    /// one transaction: a consistent snapshot.
    pub async fn export_rows(&self) -> StoreResult<(AccountsExport, Vec<NamespaceExport>)> {
        let mut tx = self.begin_read().await?;
        let conn = tx.conn()?;
        let users = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {USER_COLUMNS} FROM users ORDER BY username"
        )))
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|row| {
            let u = user_row(row)?;
            Ok(ExportedUser {
                id: u.id,
                username: u.username,
                disabled: u.disabled,
                quota_bytes: u.quota_bytes,
                created_at: u.created_at,
                password_verifier: u.password_verifier,
                recovery_verifier: u.recovery_verifier,
                bundle: u.bundle,
                bundle_rev: u.bundle_rev,
            })
        })
        .collect::<StoreResult<Vec<_>>>()?;
        let invites = sqlx::query("SELECT * FROM invites ORDER BY created_at, code_hash")
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|row| {
                let i = invite_row(row)?;
                Ok(ExportedInvite {
                    code_hash: i.code_hash,
                    username: i.username,
                    user_id: i.user_id,
                    namespace_id: i.namespace_id,
                    created_at: i.created_at,
                    expires_at: i.expires_at,
                    used_at: i.used_at,
                    quota_bytes: i.quota_bytes,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let devices = sqlx::query("SELECT * FROM devices ORDER BY created_at, id")
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|row| {
                let d = device_row(row)?;
                Ok(ExportedDevice {
                    id: d.id,
                    user_id: d.user_id,
                    name: d.name,
                    token_hash: d.token_hash,
                    created_at: d.created_at,
                    last_seen_at: d.last_seen_at,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let namespaces =
            sqlx::query("SELECT id, owner_user_id, seq, usage_bytes FROM namespaces ORDER BY id")
                .fetch_all(&mut *conn)
                .await?;
        let owners = namespaces
            .iter()
            .map(|row| {
                Ok(ExportedOwner {
                    namespace: NamespaceId::from_bytes(blob(row, "id")?),
                    owner: UserId::from_bytes(blob(row, "owner_user_id")?),
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let mounts =
            sqlx::query("SELECT user_id, namespace_id, path FROM mounts ORDER BY user_id, path")
                .fetch_all(&mut *conn)
                .await?
                .iter()
                .map(|row| {
                    Ok(ExportedMount {
                        user: UserId::from_bytes(blob(row, "user_id")?),
                        namespace: NamespaceId::from_bytes(blob(row, "namespace_id")?),
                        path: row.try_get("path")?,
                    })
                })
                .collect::<StoreResult<Vec<_>>>()?;

        let mut exported = Vec::new();
        for row in &namespaces {
            let id = NamespaceId::from_bytes(blob(row, "id")?);
            let ns = &id.as_bytes()[..];
            let entries = sqlx::query(
                "SELECT entry_id, parent_id, kind, name_tag, rev, deleted, seq FROM entries \
                 WHERE namespace_id = ? ORDER BY seq",
            )
            .bind(ns)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| {
                Ok(ExportedEntry {
                    entry_id: EntryId::from_bytes(blob(r, "entry_id")?),
                    parent_id: EntryId::from_bytes(blob(r, "parent_id")?),
                    kind: kind(r)?,
                    name_tag: NameTag::from_bytes(blob(r, "name_tag")?),
                    rev: uint(r, "rev")?,
                    deleted: r.try_get("deleted")?,
                    seq: uint(r, "seq")?,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
            let mut chunks_of: HashMap<(EntryId, u64), Vec<klenba_protocol::ChunkRef>> =
                HashMap::new();
            for r in sqlx::query(
                "SELECT entry_id, rev, chunk_id, encrypted_len FROM revision_chunks \
                 WHERE namespace_id = ? ORDER BY entry_id, rev, position",
            )
            .bind(ns)
            .fetch_all(&mut *conn)
            .await?
            {
                let key = (EntryId::from_bytes(blob(&r, "entry_id")?), uint(&r, "rev")?);
                chunks_of
                    .entry(key)
                    .or_default()
                    .push(klenba_protocol::ChunkRef {
                        id: ChunkId::from_bytes(blob(&r, "chunk_id")?),
                        len: u32::try_from(uint(&r, "encrypted_len")?)
                            .map_err(|_| StoreError::new("a chunk length out of range"))?,
                    });
            }
            let revisions = sqlx::query(
                "SELECT entry_id, rev, seq, parent_id, kind, name_tag, deleted, \
                 encrypted_metadata, device_id, created_at FROM revisions \
                 WHERE namespace_id = ? ORDER BY seq",
            )
            .bind(ns)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| {
                let entry_id = EntryId::from_bytes(blob(r, "entry_id")?);
                let rev = uint(r, "rev")?;
                let device: Option<Vec<u8>> = r.try_get("device_id")?;
                Ok(ExportedRevision {
                    entry_id,
                    rev,
                    seq: uint(r, "seq")?,
                    parent_id: EntryId::from_bytes(blob(r, "parent_id")?),
                    kind: kind(r)?,
                    name_tag: NameTag::from_bytes(blob(r, "name_tag")?),
                    deleted: r.try_get("deleted")?,
                    encrypted_metadata: r.try_get("encrypted_metadata")?,
                    device_id: device
                        .map(|d| {
                            <[u8; 16]>::try_from(d)
                                .map(DeviceId::from_bytes)
                                .map_err(|_| StoreError::new("column device_id is not 16 bytes"))
                        })
                        .transpose()?,
                    created_at: r.try_get("created_at")?,
                    chunks: chunks_of.remove(&(entry_id, rev)).unwrap_or_default(),
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
            let chunks = sqlx::query(
                "SELECT chunk_id, size, created_at, blob_name, referenced FROM chunks \
                 WHERE namespace_id = ? ORDER BY chunk_id",
            )
            .bind(ns)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| {
                Ok(ExportedChunk {
                    id: ChunkId::from_bytes(blob(r, "chunk_id")?),
                    size: uint(r, "size")?,
                    created_at: r.try_get("created_at")?,
                    blob_name: r.try_get("blob_name")?,
                    referenced: r.try_get("referenced")?,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
            exported.push(NamespaceExport {
                id,
                seq: uint(row, "seq")?,
                usage_bytes: uint(row, "usage_bytes")?,
                entries,
                revisions,
                chunks,
            });
        }
        let accounts = AccountsExport {
            users,
            invites,
            devices,
            owners,
            mounts,
        };
        Ok((accounts, exported))
    }
}

impl AccountStore for SqliteStore {
    type Tx = SqliteAccountTx;

    async fn read_accounts(&self) -> StoreResult<SqliteAccountTx> {
        Ok(SqliteAccountTx(self.begin_read().await?))
    }

    async fn write_accounts(&self) -> StoreResult<SqliteAccountTx> {
        Ok(SqliteAccountTx(self.begin_write().await?))
    }
}

impl NamespaceStore for SqliteStore {
    type Tx = SqliteNamespaceTx;

    async fn read_namespace(&self, ns: NamespaceId) -> StoreResult<SqliteNamespaceTx> {
        Ok(SqliteNamespaceTx {
            tx: self.begin_read().await?,
            ns,
        })
    }

    async fn write_namespace(&self, ns: NamespaceId) -> StoreResult<SqliteNamespaceTx> {
        Ok(SqliteNamespaceTx {
            tx: self.begin_write().await?,
            ns,
        })
    }
}

pub struct SqliteTx {
    tx: Option<Transaction<'static, Sqlite>>,
    /// Held until the transaction commits or is dropped.
    _guard: Option<OwnedMutexGuard<()>>,
}

impl SqliteTx {
    fn conn(&mut self) -> StoreResult<&mut SqliteConnection> {
        match self.tx.as_mut() {
            Some(tx) => Ok(&mut **tx),
            None => Err(StoreError::new("transaction already committed")),
        }
    }

    /// Commits, and releases the write lock.
    pub async fn commit(mut self) -> StoreResult<()> {
        match self.tx.take() {
            Some(tx) => Ok(tx.commit().await?),
            None => Err(StoreError::new("transaction already committed")),
        }
    }

    // What only a server with a data directory needs: which chunk store it uses, and
    // moving every chunk to another.

    /// Whether any chunk is stored, in any namespace.
    pub async fn has_chunks(&mut self) -> StoreResult<bool> {
        let row = sqlx::query("SELECT EXISTS (SELECT 1 FROM chunks) AS found")
            .fetch_one(self.conn()?)
            .await?;
        Ok(row.try_get("found")?)
    }

    /// Every chunk after `after`, in order of namespace and ID, at most `limit` of them:
    /// namespace, ID, size and name.
    pub async fn chunks_after(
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

    /// Records `name` as every chunk's name, as moving them to another store does.
    pub async fn set_every_chunk_name(&mut self, name: &BlobName) -> StoreResult<()> {
        sqlx::query("UPDATE chunks SET blob_name = ?")
            .bind(name.as_db())
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    /// A fact about the server itself, such as `chunk_store`.
    pub async fn server_meta(&mut self, key: &str) -> StoreResult<Option<String>> {
        let row = sqlx::query("SELECT value FROM server_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(self.conn()?)
            .await?;
        row.map(|r| Ok(r.try_get("value")?)).transpose()
    }

    pub async fn set_server_meta(&mut self, key: &str, value: &str) -> StoreResult<()> {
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
        quota_bytes: row
            .try_get::<Option<i64>, _>("quota_bytes")?
            .map(|q| q.max(0) as u64),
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

/// An accounts transaction.
pub struct SqliteAccountTx(SqliteTx);

impl SqliteAccountTx {
    fn conn(&mut self) -> StoreResult<&mut SqliteConnection> {
        self.0.conn()
    }
}

impl AccountTx for SqliteAccountTx {
    async fn commit(self) -> StoreResult<()> {
        self.0.commit().await
    }

    async fn ping(&mut self) -> StoreResult<()> {
        sqlx::query("SELECT 1").execute(self.conn()?).await?;
        Ok(())
    }

    async fn insert_invite(&mut self, invite: &InviteRow) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO invites (code_hash, username, user_id, namespace_id, created_at, \
             expires_at, used_at, quota_bytes) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&invite.code_hash[..])
        .bind(&invite.username)
        .bind(&invite.user_id.as_bytes()[..])
        .bind(&invite.namespace_id.as_bytes()[..])
        .bind(invite.created_at)
        .bind(invite.expires_at)
        .bind(invite.used_at)
        .bind(
            invite
                .quota_bytes
                .map(|q| i64::try_from(q).unwrap_or(i64::MAX)),
        )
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

    async fn user_listings(&mut self) -> StoreResult<Vec<UserListing>> {
        let rows = sqlx::query(
            "SELECT u.id, u.username, u.disabled, u.quota_bytes, \
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS devices \
             FROM users u ORDER BY u.username",
        )
        .fetch_all(self.conn()?)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(UserListing {
                    id: UserId::from_bytes(blob(row, "id")?),
                    username: row.try_get("username")?,
                    disabled: row.try_get("disabled")?,
                    quota_bytes: row
                        .try_get::<Option<i64>, _>("quota_bytes")?
                        .map(|q| q.max(0) as u64),
                    devices: uint(row, "devices")?,
                })
            })
            .collect()
    }

    async fn delete_user(&mut self, user: UserId) -> StoreResult<bool> {
        for statement in [
            "DELETE FROM devices WHERE user_id = ?1",
            "DELETE FROM invites WHERE user_id = ?1",
            "DELETE FROM mounts WHERE user_id = ?1 \
             OR namespace_id IN (SELECT id FROM namespaces WHERE owner_user_id = ?1)",
            "DELETE FROM namespaces WHERE owner_user_id = ?1",
        ] {
            sqlx::query(statement)
                .bind(&user.as_bytes()[..])
                .execute(self.conn()?)
                .await?;
        }
        let removed = sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(&user.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(removed.rows_affected() > 0)
    }

    async fn insert_namespace(&mut self, namespace: NamespaceId, owner: UserId) -> StoreResult<()> {
        sqlx::query("INSERT INTO namespaces (id, owner_user_id) VALUES (?, ?)")
            .bind(&namespace.as_bytes()[..])
            .bind(&owner.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn namespace_owner(&mut self, namespace: NamespaceId) -> StoreResult<Option<UserId>> {
        sqlx::query("SELECT owner_user_id FROM namespaces WHERE id = ?")
            .bind(&namespace.as_bytes()[..])
            .fetch_optional(self.conn()?)
            .await?
            .map(|row| Ok(UserId::from_bytes(blob(&row, "owner_user_id")?)))
            .transpose()
    }

    async fn namespaces(&mut self) -> StoreResult<Vec<NamespaceId>> {
        let rows = sqlx::query("SELECT id FROM namespaces")
            .fetch_all(self.conn()?)
            .await?;
        rows.iter()
            .map(|row| Ok(NamespaceId::from_bytes(blob(row, "id")?)))
            .collect()
    }

    async fn owned_namespaces(&mut self, user: UserId) -> StoreResult<Vec<NamespaceId>> {
        let rows = sqlx::query("SELECT id FROM namespaces WHERE owner_user_id = ? ORDER BY id")
            .bind(&user.as_bytes()[..])
            .fetch_all(self.conn()?)
            .await?;
        rows.iter()
            .map(|row| Ok(NamespaceId::from_bytes(blob(row, "id")?)))
            .collect()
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

    async fn record_auth_failure(&mut self, key: &str, at: i64) -> StoreResult<()> {
        sqlx::query("INSERT INTO auth_failures (key, at) VALUES (?, ?)")
            .bind(key)
            .bind(at)
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn auth_failures(&mut self, key: &str, since: i64) -> StoreResult<Vec<i64>> {
        Ok(
            sqlx::query_scalar("SELECT at FROM auth_failures WHERE key = ? AND at > ? ORDER BY at")
                .bind(key)
                .bind(since)
                .fetch_all(self.conn()?)
                .await?,
        )
    }

    async fn forget_auth_failures(&mut self, before: i64) -> StoreResult<()> {
        sqlx::query("DELETE FROM auth_failures WHERE at <= ?")
            .bind(before)
            .execute(self.conn()?)
            .await?;
        Ok(())
    }
}

/// A transaction on one namespace.
pub struct SqliteNamespaceTx {
    tx: SqliteTx,
    ns: NamespaceId,
}

impl SqliteNamespaceTx {
    fn conn(&mut self) -> StoreResult<&mut SqliteConnection> {
        self.tx.conn()
    }
}

impl NamespaceTx for SqliteNamespaceTx {
    async fn commit(self) -> StoreResult<()> {
        self.tx.commit().await
    }

    async fn entry(&mut self, entry: EntryId) -> StoreResult<Option<EntryRow>> {
        let namespace = self.ns;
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

    async fn revision(&mut self, entry: EntryId, rev: u64) -> StoreResult<Option<RevisionRow>> {
        let namespace = self.ns;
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

    async fn revisions_for(
        &mut self,
        keys: &[(EntryId, u64)],
    ) -> StoreResult<HashMap<(EntryId, u64), RevisionRow>> {
        let namespace = self.ns;
        let mut found = HashMap::new();
        for batch in keys.chunks(BATCH) {
            let keys = json_revision_keys(batch);
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {REVISION_COLUMNS} FROM revisions JOIN json_each(?) k \
                 ON entry_id = unhex(json_extract(k.value, '$[0]')) \
                 AND rev = json_extract(k.value, '$[1]') WHERE namespace_id = ?"
            )))
            .bind(&keys)
            .bind(&namespace.as_bytes()[..])
            .fetch_all(self.conn()?)
            .await?;
            let chunk_rows = sqlx::query(
                "SELECT c.entry_id, c.rev, c.chunk_id, c.encrypted_len FROM revision_chunks c \
                 JOIN json_each(?) k ON c.entry_id = unhex(json_extract(k.value, '$[0]')) \
                 AND c.rev = json_extract(k.value, '$[1]') WHERE c.namespace_id = ? \
                 ORDER BY c.entry_id, c.rev, c.position",
            )
            .bind(&keys)
            .bind(&namespace.as_bytes()[..])
            .fetch_all(self.conn()?)
            .await?;
            let mut chunks: HashMap<(EntryId, u64), Vec<ChunkRef>> = HashMap::new();
            for row in &chunk_rows {
                chunks
                    .entry((
                        EntryId::from_bytes(blob(row, "entry_id")?),
                        uint(row, "rev")?,
                    ))
                    .or_default()
                    .push(chunk_ref(row)?);
            }
            for row in &rows {
                let key = (
                    EntryId::from_bytes(blob(row, "entry_id")?),
                    uint(row, "rev")?,
                );
                let revision = revision_row(row, chunks.remove(&key).unwrap_or_default())?;
                found.insert(key, revision);
            }
        }
        Ok(found)
    }

    async fn live_child_exists(&mut self, parent: EntryId) -> StoreResult<bool> {
        let namespace = self.ns;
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
        parent: EntryId,
        name_tag: NameTag,
        except: Option<EntryId>,
    ) -> StoreResult<bool> {
        let namespace = self.ns;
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

    async fn next_seq(&mut self) -> StoreResult<u64> {
        let namespace = self.ns;
        let row = sqlx::query("UPDATE namespaces SET seq = seq + 1 WHERE id = ? RETURNING seq")
            .bind(&namespace.as_bytes()[..])
            .fetch_one(self.conn()?)
            .await?;
        uint(&row, "seq")
    }

    async fn seq(&mut self) -> StoreResult<u64> {
        let namespace = self.ns;
        sqlx::query("SELECT seq FROM namespaces WHERE id = ?")
            .bind(&namespace.as_bytes()[..])
            .fetch_optional(self.conn()?)
            .await?
            .map_or(Ok(0), |row| uint(&row, "seq"))
    }

    async fn put_entry(&mut self, entry: &EntryRow) -> StoreResult<()> {
        let namespace = self.ns;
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

    async fn insert_revision(&mut self, revision: &RevisionRow) -> StoreResult<()> {
        let namespace = self.ns;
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

    async fn changed_entries(&mut self, since: u64, limit: u32) -> StoreResult<Vec<EntryRow>> {
        let namespace = self.ns;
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

    async fn revisions_since(&mut self, since: u64, limit: u32) -> StoreResult<Vec<RevisionRow>> {
        let namespace = self.ns;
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

    async fn chunk_sizes(&mut self, ids: &[ChunkId]) -> StoreResult<HashMap<ChunkId, u64>> {
        let namespace = self.ns;
        let mut sizes = HashMap::new();
        for batch in ids.chunks(BATCH) {
            let rows = sqlx::query(
                "SELECT chunk_id, size FROM chunks WHERE namespace_id = ? \
                 AND chunk_id IN (SELECT unhex(value) FROM json_each(?))",
            )
            .bind(&namespace.as_bytes()[..])
            .bind(json_ids(batch))
            .fetch_all(self.conn()?)
            .await?;
            for row in &rows {
                sizes.insert(
                    ChunkId::from_bytes(blob(row, "chunk_id")?),
                    uint(row, "size")?,
                );
            }
        }
        Ok(sizes)
    }

    async fn chunk_name(&mut self, id: ChunkId) -> StoreResult<Option<BlobName>> {
        let namespace = self.ns;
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
        id: ChunkId,
        size: u64,
        created_at: i64,
        name: &BlobName,
    ) -> StoreResult<()> {
        let namespace = self.ns;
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

    async fn delete_chunk(&mut self, id: ChunkId) -> StoreResult<()> {
        let namespace = self.ns;
        sqlx::query("DELETE FROM chunks WHERE namespace_id = ? AND chunk_id = ?")
            .bind(&namespace.as_bytes()[..])
            .bind(&id.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn unreferenced_chunks(
        &mut self,
        created_before: i64,
    ) -> StoreResult<Vec<(ChunkId, u64, BlobName)>> {
        let namespace = self.ns;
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

    async fn add_usage(&mut self, delta: i64) -> StoreResult<()> {
        let namespace = self.ns;
        sqlx::query("UPDATE namespaces SET usage_bytes = MAX(0, usage_bytes + ?) WHERE id = ?")
            .bind(delta)
            .bind(&namespace.as_bytes()[..])
            .execute(self.conn()?)
            .await?;
        Ok(())
    }

    async fn usage(&mut self) -> StoreResult<u64> {
        let namespace = self.ns;
        sqlx::query("SELECT usage_bytes FROM namespaces WHERE id = ?")
            .bind(&namespace.as_bytes()[..])
            .fetch_optional(self.conn()?)
            .await?
            .map_or(Ok(0), |row| uint(&row, "usage_bytes"))
    }

    async fn purge(&mut self) -> StoreResult<()> {
        let namespace = self.ns;
        for statement in [
            "DELETE FROM revision_chunks WHERE namespace_id = ?",
            "DELETE FROM revisions WHERE namespace_id = ?",
            "DELETE FROM entries WHERE namespace_id = ?",
            "DELETE FROM chunks WHERE namespace_id = ?",
            "UPDATE namespaces SET seq = 0, usage_bytes = 0 WHERE id = ?",
        ] {
            sqlx::query(statement)
                .bind(&namespace.as_bytes()[..])
                .execute(self.conn()?)
                .await?;
        }
        Ok(())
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
        let mut tx = store.write_accounts().await.unwrap();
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
        let mut tx = store.write_namespace(ns).await.unwrap();
        let seq = tx.next_seq().await.unwrap();
        let row = EntryRow {
            entry_id: EntryId::from_bytes([id; 16]),
            parent_id: EntryId::ROOT,
            kind: EntryKind::File,
            name_tag: NameTag::from_bytes([id; 32]),
            rev,
            deleted,
            seq,
        };
        tx.put_entry(&row).await.unwrap();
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
        let mut tx = store.write_accounts().await.unwrap();
        tx.insert_user(&user(2)).await.unwrap();
        tx.insert_namespace(b, user(2).id).await.unwrap();
        tx.commit().await.unwrap();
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

        let seq = |r: Option<RevisionRow>| r.unwrap().seq;
        for (ns, id, rev, expected) in [
            (a, 1, 1, 1),
            (a, 2, 1, 2),
            (a, 1, 2, 3),
            (a, 2, 2, 4),
            (b, 3, 1, 1),
            (b, 3, 2, 2),
        ] {
            let mut tx = store.read_namespace(ns).await.unwrap();
            let revision = tx.revision(EntryId::from_bytes([id; 16]), rev).await;
            assert_eq!(seq(revision.unwrap()), expected, "entry {id} rev {rev}");
        }
        // The changes feed is as it was.
        let mut tx = store.read_namespace(a).await.unwrap();
        let changed = tx.changed_entries(0, 10).await.unwrap();
        assert_eq!(
            changed.iter().map(|e| (e.rev, e.seq)).collect::<Vec<_>>(),
            vec![(2, 3), (2, 4)]
        );
        drop(tx);

        // New commits carry on from the counter.
        let mut tx = store.write_namespace(a).await.unwrap();
        assert_eq!(tx.next_seq().await.unwrap(), 5);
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

        let mut tx = store.read_namespace(ns).await.unwrap();
        assert_eq!(tx.chunk_name(chunk).await.unwrap(), Some(BlobName::Old));
        drop(tx);
        let mut tx = store.begin_write().await.unwrap();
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
    async fn which_chunks_exist_across_namespaces() {
        let (store, _dir) = temp_store().await;
        let (_, ns) = with_namespace(&store).await;
        assert!(
            !store
                .begin_read()
                .await
                .unwrap()
                .has_chunks()
                .await
                .unwrap()
        );
        let (a, b) = (ChunkId::from_bytes([1; 32]), ChunkId::from_bytes([2; 32]));
        let mut tx = store.write_namespace(ns).await.unwrap();
        tx.insert_chunk(a, 10, 0, &BlobName::Suffix("a1".into()))
            .await
            .unwrap();
        tx.insert_chunk(b, 20, 0, &BlobName::Old).await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = store.begin_write().await.unwrap();
        assert!(tx.has_chunks().await.unwrap());
        assert_eq!(
            tx.chunks_after(None, 1).await.unwrap(),
            vec![(ns, a, 10, BlobName::Suffix("a1".into()))]
        );
        assert_eq!(
            tx.chunks_after(Some((ns, a)), 10).await.unwrap(),
            vec![(ns, b, 20, BlobName::Old)]
        );
        let moved = BlobName::Suffix("moved".into());
        tx.set_every_chunk_name(&moved).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = store.read_namespace(ns).await.unwrap();
        assert_eq!(tx.chunk_name(b).await.unwrap(), Some(moved));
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
        reopened
            .read_accounts()
            .await
            .unwrap()
            .ping()
            .await
            .unwrap();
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
        let mut tx = store.write_namespace(ns).await.unwrap();
        tx.put_entry(&entry(1, EntryId::ROOT, 5, 1)).await.unwrap();
        assert!(tx.put_entry(&entry(2, EntryId::ROOT, 5, 2)).await.is_err());
        drop(tx);
        // A deleted entry does not hold its name, and other folders are separate.
        let mut tx = store.write_namespace(ns).await.unwrap();
        let mut gone = entry(1, EntryId::ROOT, 5, 1);
        gone.deleted = true;
        tx.put_entry(&gone).await.unwrap();
        tx.put_entry(&entry(2, EntryId::ROOT, 5, 2)).await.unwrap();
        tx.put_entry(&entry(3, EntryId::from_bytes([2; 16]), 5, 3))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}
