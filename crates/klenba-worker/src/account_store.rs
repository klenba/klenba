//! The accounts' storage on the Accounts object's SQLite: the server's account tables,
//! the failed sign-ins, and the server secret. Transactions and calls are as
//! [`crate::sql`] says.

use klenba_core::{NamespaceId, UserId};
use klenba_protocol::DeviceId;
use klenba_protocol::export::{
    AccountsExport, ExportedDevice, ExportedInvite, ExportedMount, ExportedOwner, ExportedUser,
};
use klenba_rules::store::{
    AccountStore, AccountTx, DeviceRow, InviteRow, StoreResult, UserListing, UserRow,
};
use worker::SqlStorageValue as V;

use crate::sql::{Row, Sql, SqlTx, blob, err, int, text};

/// The accounts schema's migrations, oldest first: append, never change one.
pub const MIGRATIONS: &[&[&str]] = &[SCHEMA_1, SCHEMA_2];

/// The first version. `IF NOT EXISTS` throughout, as the object made before versions were
/// recorded already has these tables.
/// An invite carries the quota its user is created with.
const SCHEMA_2: &[&str] = &["ALTER TABLE invites ADD COLUMN quota_bytes INTEGER"];

const SCHEMA_1: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS users (id BLOB PRIMARY KEY, username TEXT NOT NULL UNIQUE, \
     disabled INTEGER NOT NULL DEFAULT 0, quota_bytes INTEGER, created_at INTEGER NOT NULL, \
     password_verifier BLOB NOT NULL, recovery_verifier BLOB NOT NULL, bundle BLOB NOT NULL, \
     bundle_rev INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invites (code_hash BLOB PRIMARY KEY, username TEXT NOT NULL, \
     user_id BLOB NOT NULL, namespace_id BLOB NOT NULL, created_at INTEGER NOT NULL, \
     expires_at INTEGER NOT NULL, used_at INTEGER)",
    "CREATE INDEX IF NOT EXISTS invites_username ON invites (username)",
    "CREATE TABLE IF NOT EXISTS devices (id BLOB PRIMARY KEY, \
     user_id BLOB NOT NULL REFERENCES users (id), name TEXT NOT NULL, \
     token_hash BLOB NOT NULL UNIQUE, created_at INTEGER NOT NULL, \
     last_seen_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS namespaces (id BLOB PRIMARY KEY, \
     owner_user_id BLOB NOT NULL REFERENCES users (id))",
    "CREATE TABLE IF NOT EXISTS mounts (user_id BLOB NOT NULL REFERENCES users (id), \
     namespace_id BLOB NOT NULL REFERENCES namespaces (id), path TEXT NOT NULL, \
     PRIMARY KEY (user_id, namespace_id))",
    "CREATE TABLE IF NOT EXISTS auth_failures (key TEXT NOT NULL, at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS auth_failures_by_key ON auth_failures (key, at)",
    "CREATE INDEX IF NOT EXISTS auth_failures_by_time ON auth_failures (at)",
    // The server secret, for prelogin's fake salts: one row, made when the object is.
    "CREATE TABLE IF NOT EXISTS secret (id INTEGER PRIMARY KEY CHECK (id = 1), \
     value BLOB NOT NULL)",
];

/// The accounts' storage: the Accounts object's SQLite.
#[derive(Clone)]
pub struct DoAccountStore(pub Sql);

/// A transaction on the accounts.
pub struct DoAccountTx(SqlTx);

impl DoAccountStore {
    /// Makes the server secret unless there is one: 32 bytes from the platform's
    /// cryptographic random numbers. Outside any call, when the object starts.
    pub fn make_secret(&self) -> StoreResult<()> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(err)?;
        let mut tx = self.0.tx();
        tx.write(
            "INSERT OR IGNORE INTO secret (id, value) VALUES (1, ?)",
            vec![blob(&secret)],
        )?;
        tx.commit();
        Ok(())
    }

    /// The server secret.
    pub fn secret(&self) -> StoreResult<[u8; 32]> {
        self.0
            .tx()
            .row("SELECT value FROM secret WHERE id = 1", vec![])?
            .ok_or_else(|| err("there is no server secret"))?
            .bytes(0)
    }
}

/// For the import from a home server (`crate::import`).
impl DoAccountStore {
    /// Replaces the server secret with the home server's, so unknown usernames keep their
    /// fake salts. Inside the import's call.
    pub fn set_secret(&self, secret: &[u8; 32]) -> StoreResult<()> {
        let mut tx = self.0.tx();
        tx.write(
            "INSERT OR REPLACE INTO secret (id, value) VALUES (1, ?)",
            vec![blob(secret)],
        )?;
        tx.commit();
        Ok(())
    }

    /// Every account row, in the order the home server's export lists them.
    pub fn export_rows(&self) -> StoreResult<AccountsExport> {
        let mut tx = self.0.tx();
        let users = tx
            .rows(
                &format!("SELECT {USER_COLUMNS} FROM users ORDER BY username"),
                vec![],
            )?
            .iter()
            .map(|r| {
                let u = user_row(r)?;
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
        let invites = tx
            .rows(
                &format!("SELECT {INVITE_COLUMNS} FROM invites ORDER BY created_at, code_hash"),
                vec![],
            )?
            .iter()
            .map(|r| {
                let i = invite_row(r)?;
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
        let devices = tx
            .rows(
                &format!("SELECT {DEVICE_COLUMNS} FROM devices ORDER BY created_at, id"),
                vec![],
            )?
            .iter()
            .map(|r| {
                let d = device_row(r)?;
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
        let owners = tx
            .rows(
                "SELECT id, owner_user_id FROM namespaces ORDER BY id",
                vec![],
            )?
            .iter()
            .map(|r| {
                Ok(ExportedOwner {
                    namespace: NamespaceId::from_bytes(r.bytes(0)?),
                    owner: UserId::from_bytes(r.bytes(1)?),
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let mounts = tx
            .rows(
                "SELECT user_id, namespace_id, path FROM mounts ORDER BY user_id, path",
                vec![],
            )?
            .iter()
            .map(|r| {
                Ok(ExportedMount {
                    user: UserId::from_bytes(r.bytes(0)?),
                    namespace: NamespaceId::from_bytes(r.bytes(1)?),
                    path: r.string(2)?,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(AccountsExport {
            users,
            invites,
            devices,
            owners,
            mounts,
        })
    }
}

impl AccountStore for DoAccountStore {
    type Tx = DoAccountTx;

    async fn read_accounts(&self) -> StoreResult<DoAccountTx> {
        Ok(DoAccountTx(self.0.tx()))
    }

    async fn write_accounts(&self) -> StoreResult<DoAccountTx> {
        Ok(DoAccountTx(self.0.tx()))
    }
}

fn time(value: i64) -> V {
    V::Integer(value)
}

fn opt_uint(value: Option<u64>) -> V {
    value.map_or(V::Null, int)
}

const USER_COLUMNS: &str = "id, username, disabled, quota_bytes, created_at, \
                            password_verifier, recovery_verifier, bundle, bundle_rev";
const INVITE_COLUMNS: &str =
    "code_hash, username, user_id, namespace_id, created_at, expires_at, used_at, quota_bytes";
const DEVICE_COLUMNS: &str = "id, user_id, name, token_hash, created_at, last_seen_at";

fn quota(r: &Row, i: usize) -> StoreResult<Option<u64>> {
    Ok(r.opt_int(i)?.map(|q| q.max(0) as u64))
}

fn user_row(r: &Row) -> StoreResult<UserRow> {
    Ok(UserRow {
        id: UserId::from_bytes(r.bytes(0)?),
        username: r.string(1)?,
        disabled: r.int(2)? != 0,
        quota_bytes: quota(r, 3)?,
        created_at: r.int(4)?,
        password_verifier: r.bytes(5)?,
        recovery_verifier: r.bytes(6)?,
        bundle: r.vec(7)?,
        bundle_rev: r.uint(8)?,
    })
}

fn invite_row(r: &Row) -> StoreResult<InviteRow> {
    Ok(InviteRow {
        code_hash: r.bytes(0)?,
        username: r.string(1)?,
        user_id: UserId::from_bytes(r.bytes(2)?),
        namespace_id: NamespaceId::from_bytes(r.bytes(3)?),
        created_at: r.int(4)?,
        expires_at: r.int(5)?,
        used_at: r.opt_int(6)?,
        quota_bytes: quota(r, 7)?,
    })
}

fn device_row(r: &Row) -> StoreResult<DeviceRow> {
    Ok(DeviceRow {
        id: DeviceId::from_bytes(r.bytes(0)?),
        user_id: UserId::from_bytes(r.bytes(1)?),
        name: r.string(2)?,
        token_hash: r.bytes(3)?,
        created_at: r.int(4)?,
        last_seen_at: r.int(5)?,
    })
}

fn namespace_ids(rows: Vec<Row>) -> StoreResult<Vec<NamespaceId>> {
    rows.iter()
        .map(|r| Ok(NamespaceId::from_bytes(r.bytes(0)?)))
        .collect()
}

impl AccountTx for DoAccountTx {
    async fn commit(self) -> StoreResult<()> {
        self.0.commit();
        Ok(())
    }

    async fn ping(&mut self) -> StoreResult<()> {
        self.0.rows("SELECT 1", vec![]).map(drop)
    }

    async fn insert_invite(&mut self, invite: &InviteRow) -> StoreResult<()> {
        self.0.write(
            &format!("INSERT INTO invites ({INVITE_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?)"),
            vec![
                blob(&invite.code_hash),
                text(&invite.username),
                blob(invite.user_id.as_bytes()),
                blob(invite.namespace_id.as_bytes()),
                time(invite.created_at),
                time(invite.expires_at),
                invite.used_at.map_or(V::Null, time),
                invite.quota_bytes.map_or(V::Null, int),
            ],
        )
    }

    async fn invite(&mut self, code_hash: &[u8; 32]) -> StoreResult<Option<InviteRow>> {
        self.0
            .row(
                &format!("SELECT {INVITE_COLUMNS} FROM invites WHERE code_hash = ?"),
                vec![blob(code_hash)],
            )?
            .map(|r| invite_row(&r))
            .transpose()
    }

    async fn mark_invite_used(&mut self, code_hash: &[u8; 32], at: i64) -> StoreResult<()> {
        self.0.write(
            "UPDATE invites SET used_at = ? WHERE code_hash = ?",
            vec![time(at), blob(code_hash)],
        )
    }

    async fn username_reserved(&mut self, username: &str, now: i64) -> StoreResult<bool> {
        let row = self.0.row(
            "SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1) \
                 OR EXISTS (SELECT 1 FROM invites WHERE username = ?1 AND used_at IS NULL \
                            AND expires_at > ?2)",
            vec![text(username), time(now)],
        )?;
        Ok(row.map(|r| r.int(0)).transpose()?.unwrap_or(0) != 0)
    }

    async fn insert_user(&mut self, user: &UserRow) -> StoreResult<()> {
        self.0.write(
            &format!("INSERT INTO users ({USER_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"),
            vec![
                blob(user.id.as_bytes()),
                text(&user.username),
                V::Integer(i64::from(user.disabled)),
                opt_uint(user.quota_bytes),
                time(user.created_at),
                blob(&user.password_verifier),
                blob(&user.recovery_verifier),
                blob(&user.bundle),
                int(user.bundle_rev),
            ],
        )
    }

    async fn user(&mut self, id: UserId) -> StoreResult<Option<UserRow>> {
        self.0
            .row(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?"),
                vec![blob(id.as_bytes())],
            )?
            .map(|r| user_row(&r))
            .transpose()
    }

    async fn user_by_username(&mut self, username: &str) -> StoreResult<Option<UserRow>> {
        self.0
            .row(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE username = ?"),
                vec![text(username)],
            )?
            .map(|r| user_row(&r))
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
        self.0.write(
            "UPDATE users SET bundle = ?, bundle_rev = ?, \
             password_verifier = COALESCE(?, password_verifier), \
             recovery_verifier = COALESCE(?, recovery_verifier) WHERE id = ?",
            vec![
                blob(bundle),
                int(bundle_rev),
                password_verifier.map_or(V::Null, |v| blob(&v)),
                recovery_verifier.map_or(V::Null, |v| blob(&v)),
                blob(user.as_bytes()),
            ],
        )
    }

    async fn set_disabled(&mut self, username: &str, disabled: bool) -> StoreResult<bool> {
        let changed = self.0.write_returning(
            "UPDATE users SET disabled = ? WHERE username = ? RETURNING 1",
            vec![V::Integer(i64::from(disabled)), text(username)],
        )?;
        Ok(!changed.is_empty())
    }

    async fn set_quota(&mut self, username: &str, quota_bytes: Option<u64>) -> StoreResult<bool> {
        let changed = self.0.write_returning(
            "UPDATE users SET quota_bytes = ? WHERE username = ? RETURNING 1",
            vec![opt_uint(quota_bytes), text(username)],
        )?;
        Ok(!changed.is_empty())
    }

    async fn user_listings(&mut self) -> StoreResult<Vec<UserListing>> {
        self.0
            .rows(
                "SELECT u.id, u.username, u.disabled, u.quota_bytes, \
                    (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) \
                 FROM users u ORDER BY u.username",
                vec![],
            )?
            .iter()
            .map(|r| {
                Ok(UserListing {
                    id: UserId::from_bytes(r.bytes(0)?),
                    username: r.string(1)?,
                    disabled: r.int(2)? != 0,
                    quota_bytes: quota(r, 3)?,
                    devices: r.uint(4)?,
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
            self.0.write(statement, vec![blob(user.as_bytes())])?;
        }
        let removed = self.0.write_returning(
            "DELETE FROM users WHERE id = ? RETURNING 1",
            vec![blob(user.as_bytes())],
        )?;
        Ok(!removed.is_empty())
    }

    async fn insert_namespace(&mut self, namespace: NamespaceId, owner: UserId) -> StoreResult<()> {
        self.0.write(
            "INSERT INTO namespaces (id, owner_user_id) VALUES (?, ?)",
            vec![blob(namespace.as_bytes()), blob(owner.as_bytes())],
        )
    }

    async fn namespace_owner(&mut self, namespace: NamespaceId) -> StoreResult<Option<UserId>> {
        self.0
            .row(
                "SELECT owner_user_id FROM namespaces WHERE id = ?",
                vec![blob(namespace.as_bytes())],
            )?
            .map(|r| Ok(UserId::from_bytes(r.bytes(0)?)))
            .transpose()
    }

    async fn owned_namespaces(&mut self, user: UserId) -> StoreResult<Vec<NamespaceId>> {
        namespace_ids(self.0.rows(
            "SELECT id FROM namespaces WHERE owner_user_id = ? ORDER BY id",
            vec![blob(user.as_bytes())],
        )?)
    }

    async fn namespaces(&mut self) -> StoreResult<Vec<NamespaceId>> {
        namespace_ids(self.0.rows("SELECT id FROM namespaces", vec![])?)
    }

    async fn insert_mount(
        &mut self,
        user: UserId,
        namespace: NamespaceId,
        path: &str,
    ) -> StoreResult<()> {
        self.0.write(
            "INSERT INTO mounts (user_id, namespace_id, path) VALUES (?, ?, ?)",
            vec![
                blob(user.as_bytes()),
                blob(namespace.as_bytes()),
                text(path),
            ],
        )
    }

    async fn mounts(&mut self, user: UserId) -> StoreResult<Vec<(NamespaceId, String)>> {
        self.0
            .rows(
                "SELECT namespace_id, path FROM mounts WHERE user_id = ? ORDER BY path",
                vec![blob(user.as_bytes())],
            )?
            .iter()
            .map(|r| Ok((NamespaceId::from_bytes(r.bytes(0)?), r.string(1)?)))
            .collect()
    }

    async fn insert_device(&mut self, device: &DeviceRow) -> StoreResult<()> {
        self.0.write(
            &format!("INSERT INTO devices ({DEVICE_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?)"),
            vec![
                blob(device.id.as_bytes()),
                blob(device.user_id.as_bytes()),
                text(&device.name),
                blob(&device.token_hash),
                time(device.created_at),
                time(device.last_seen_at),
            ],
        )
    }

    async fn device_by_token(&mut self, token_hash: &[u8; 32]) -> StoreResult<Option<DeviceRow>> {
        self.0
            .row(
                &format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE token_hash = ?"),
                vec![blob(token_hash)],
            )?
            .map(|r| device_row(&r))
            .transpose()
    }

    async fn devices(&mut self, user: UserId) -> StoreResult<Vec<DeviceRow>> {
        self.0
            .rows(
                &format!(
                    "SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = ? \
                     ORDER BY created_at, id"
                ),
                vec![blob(user.as_bytes())],
            )?
            .iter()
            .map(device_row)
            .collect()
    }

    async fn delete_device(&mut self, user: UserId, device: DeviceId) -> StoreResult<bool> {
        let deleted = self.0.write_returning(
            "DELETE FROM devices WHERE id = ? AND user_id = ? RETURNING 1",
            vec![blob(device.as_bytes()), blob(user.as_bytes())],
        )?;
        Ok(!deleted.is_empty())
    }

    async fn touch_device(&mut self, device: DeviceId, at: i64) -> StoreResult<()> {
        self.0.write(
            "UPDATE devices SET last_seen_at = ? WHERE id = ?",
            vec![time(at), blob(device.as_bytes())],
        )
    }

    async fn record_auth_failure(&mut self, key: &str, at: i64) -> StoreResult<()> {
        self.0.write(
            "INSERT INTO auth_failures (key, at) VALUES (?, ?)",
            vec![text(key), time(at)],
        )
    }

    async fn auth_failures(&mut self, key: &str, since: i64) -> StoreResult<Vec<i64>> {
        self.0
            .rows(
                "SELECT at FROM auth_failures WHERE key = ? AND at > ? ORDER BY at",
                vec![text(key), time(since)],
            )?
            .iter()
            .map(|r| r.int(0))
            .collect()
    }

    async fn forget_auth_failures(&mut self, before: i64) -> StoreResult<()> {
        self.0.write(
            "DELETE FROM auth_failures WHERE at <= ?",
            vec![time(before)],
        )
    }
}
