//! The sync state database: the synced tree, the remote tree and the cursor.
//!
//! It lives in the data directory, outside the synced folder, and belongs to one
//! account on one computer. Every write that records progress is its own transaction,
//! so an interrupted run leaves the state describing exactly what was done.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId};
use klenba_protocol::DeviceId;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, SqliteConnection, SqlitePool};

/// Revisions read from the database at a time when loading the history.
const HISTORY_PAGE: i64 = 5_000;

use super::model::{Content, Fingerprint, Node, RemoteNode, RemoteTree, SyncedNode, SyncedTree};
use super::plan::{Record, Release, StashRecord};
use crate::config::Paths;
use crate::error::{Error, Result};
use crate::history::model::{Body, Revision};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");

pub const STATE_FILE: &str = "state.db";

pub fn state_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(STATE_FILE)
}

fn db_error(e: impl std::fmt::Display) -> Error {
    Error::other(format!("the sync state database failed: {e}"))
}

/// A remote row as the changes feed produced it, ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteRow {
    Live(RemoteNode),
    Deleted { id: EntryId, rev: u64 },
    Unreadable { id: EntryId, rev: u64 },
}

pub struct State {
    pool: SqlitePool,
}

fn kind_str(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
    }
}

fn kind_of(text: &str) -> Result<EntryKind> {
    match text {
        "file" => Ok(EntryKind::File),
        "dir" => Ok(EntryKind::Dir),
        other => Err(db_error(format!("unknown kind {other}"))),
    }
}

fn id_of(row: &SqliteRow, column: &str) -> Result<EntryId> {
    let bytes: Vec<u8> = row.try_get(column).map_err(db_error)?;
    Ok(EntryId::from_bytes(
        bytes.try_into().map_err(|_| db_error("bad entry id"))?,
    ))
}

fn chunks_json(chunks: &[ChunkRef]) -> String {
    let list: Vec<(String, u32)> = chunks
        .iter()
        .map(|c| (c.id.to_hex(), c.encrypted_len))
        .collect();
    serde_json::to_string(&list).expect("plain data serializes")
}

fn chunks_of(text: &str) -> Result<Vec<ChunkRef>> {
    let list: Vec<(String, u32)> = serde_json::from_str(text).map_err(db_error)?;
    list.into_iter()
        .map(|(id, len)| {
            Ok(ChunkRef {
                id: ChunkId::from_hex(&id).ok_or_else(|| db_error("bad chunk id"))?,
                encrypted_len: len,
            })
        })
        .collect()
}

fn node_of(row: &SqliteRow) -> Result<Node> {
    let kind = kind_of(&row.try_get::<String, _>("kind").map_err(db_error)?)?;
    let content = match kind {
        EntryKind::Dir => None,
        EntryKind::File => Some(Content {
            size: row.try_get::<i64, _>("size").map_err(db_error)? as u64,
            exec: row.try_get("exec").map_err(db_error)?,
            chunks: chunks_of(&row.try_get::<String, _>("chunks").map_err(db_error)?)?,
        }),
    };
    Ok(Node {
        id: id_of(row, "entry_id")?,
        parent: id_of(row, "parent_id")?,
        name: row.try_get("name").map_err(db_error)?,
        kind,
        mtime_ns: row.try_get("mtime_ns").map_err(db_error)?,
        content,
    })
}

impl State {
    /// Opens the database, creating it if needed, and applies migrations.
    pub async fn open(path: &Path) -> Result<State> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(db_error)?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(db_error)?;
        MIGRATOR.run(&pool).await.map_err(db_error)?;
        Ok(State { pool })
    }

    pub async fn close(self) {
        self.pool.close().await;
    }

    pub async fn meta(&self, key: &str) -> Result<Option<String>> {
        sqlx::query("SELECT value FROM meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .map(|r| r.try_get("value").map_err(db_error))
            .transpose()
    }

    pub async fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        sqlx::query("INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
            .bind(key)
            .bind(value)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn cursor(&self) -> Result<u64> {
        Ok(self
            .meta("cursor")
            .await?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// Whether this computer has ever synced: then the folder can no longer be moved.
    pub async fn has_synced(&self) -> Result<bool> {
        let synced: i64 = sqlx::query("SELECT COUNT(*) AS n FROM synced")
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)?
            .try_get("n")
            .map_err(db_error)?;
        Ok(synced > 0 || self.cursor().await? > 0 || self.meta("folder_identity").await?.is_some())
    }

    pub async fn synced(&self) -> Result<SyncedTree> {
        let rows = sqlx::query("SELECT * FROM synced")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        let mut tree = HashMap::new();
        for row in &rows {
            let node = node_of(row)?;
            let fp_inode: Option<i64> = row.try_get("fp_inode").map_err(db_error)?;
            let fingerprint = match fp_inode {
                Some(inode) => Some(Fingerprint {
                    size: row.try_get::<i64, _>("fp_size").map_err(db_error)? as u64,
                    mtime_ns: row.try_get("fp_mtime_ns").map_err(db_error)?,
                    inode: inode as u64,
                }),
                None => None,
            };
            let rev: i64 = row.try_get("rev").map_err(db_error)?;
            let pending: Option<i64> = row.try_get("pending_inode").map_err(db_error)?;
            tree.insert(
                node.id,
                SyncedNode {
                    node,
                    rev: rev as u64,
                    fingerprint,
                    pending_inode: pending.map(|i| i as u64),
                },
            );
        }
        Ok(tree)
    }

    /// Records that `synced` is now agreed. One transaction.
    pub async fn put_synced(&self, synced: &SyncedNode) -> Result<()> {
        self.record(&[(synced.node.id, Record::Put(synced.clone()))])
            .await
    }

    pub async fn remove_synced(&self, id: EntryId) -> Result<()> {
        self.record(&[(id, Record::Remove)]).await
    }

    /// Writes progress records, together.
    pub async fn record(&self, records: &[(EntryId, Record)]) -> Result<()> {
        self.write(records, None).await
    }

    /// Writes progress records and drops the stash row of `unstashed`, together.
    pub async fn record_unstashed(
        &self,
        records: &[(EntryId, Record)],
        unstashed: EntryId,
    ) -> Result<()> {
        self.write(records, Some(unstashed)).await
    }

    async fn write(&self, records: &[(EntryId, Record)], unstashed: Option<EntryId>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        for (id, record) in records {
            match record {
                Record::Put(row) => write_synced(&mut tx, row).await?,
                Record::Remove => {
                    sqlx::query("DELETE FROM synced WHERE entry_id = ?")
                        .bind(&id.as_bytes()[..])
                        .execute(&mut *tx)
                        .await
                        .map_err(db_error)?;
                }
            }
        }
        if let Some(id) = unstashed {
            sqlx::query("DELETE FROM stash WHERE entry_id = ?")
                .bind(&id.as_bytes()[..])
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }

    /// Keeps what the next run needs to put a stashed item back. Written before the stash.
    pub async fn put_stash(&self, stash: &StashRecord) -> Result<()> {
        let names = |p: &[String]| serde_json::to_string(p).expect("plain data serializes");
        let replaces: Vec<String> = stash.replaces.iter().map(EntryId::to_hex).collect();
        sqlx::query(
            "INSERT OR REPLACE INTO stash (entry_id, from_path, to_path, new_folders, release_owner, \
             release_forget, replaces) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&stash.id.as_bytes()[..])
        .bind(names(&stash.from))
        .bind(names(&stash.to))
        .bind(stash.new_folders as i64)
        .bind(stash.release.map(|r| r.owner.as_bytes().to_vec()))
        .bind(stash.release.is_some_and(|r| r.forget))
        .bind(serde_json::to_string(&replaces).expect("plain data serializes"))
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    /// Every item a run stashed and has not put in place yet.
    pub async fn stashes(&self) -> Result<Vec<StashRecord>> {
        let rows = sqlx::query("SELECT * FROM stash")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        let json = |row: &SqliteRow, column: &str| -> Result<Vec<String>> {
            serde_json::from_str(&row.try_get::<String, _>(column).map_err(db_error)?)
                .map_err(db_error)
        };
        rows.iter()
            .map(|row| {
                let owner: Option<Vec<u8>> = row.try_get("release_owner").map_err(db_error)?;
                let release = match owner {
                    Some(bytes) => Some(Release {
                        owner: EntryId::from_bytes(
                            bytes.try_into().map_err(|_| db_error("bad entry id"))?,
                        ),
                        forget: row.try_get("release_forget").map_err(db_error)?,
                    }),
                    None => None,
                };
                Ok(StashRecord {
                    id: id_of(row, "entry_id")?,
                    from: json(row, "from_path")?,
                    to: json(row, "to_path")?,
                    new_folders: row.try_get::<i64, _>("new_folders").map_err(db_error)? as usize,
                    release,
                    replaces: json(row, "replaces")?
                        .iter()
                        .map(|h| EntryId::from_hex(h).ok_or_else(|| db_error("bad entry id")))
                        .collect::<Result<_>>()?,
                })
            })
            .collect()
    }

    pub async fn remote(&self) -> Result<RemoteTree> {
        let rows = sqlx::query("SELECT * FROM remote")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        let mut tree = RemoteTree::default();
        for row in &rows {
            let id = id_of(row, "entry_id")?;
            if row.try_get::<bool, _>("unreadable").map_err(db_error)? {
                tree.unreadable.insert(id);
            } else if row.try_get::<bool, _>("deleted").map_err(db_error)? {
                tree.deleted.insert(id);
            } else {
                let rev: i64 = row.try_get("rev").map_err(db_error)?;
                tree.live.insert(
                    id,
                    RemoteNode {
                        node: node_of(row)?,
                        rev: rev as u64,
                    },
                );
            }
        }
        Ok(tree)
    }

    /// Stores one page of the changes feed and its cursor, together.
    pub async fn apply_page(&self, rows: &[RemoteRow], cursor: u64) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        for row in rows {
            put_remote(&mut tx, row).await?;
        }
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'cursor'")
            .bind(cursor.to_string())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Records the server's state for one entry after this computer changed it.
    pub async fn put_remote(&self, row: &RemoteRow) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        put_remote(&mut tx, row).await?;
        tx.commit().await.map_err(db_error)
    }

    /// Where the next fetch of the revision feed starts.
    pub async fn history_cursor(&self) -> Result<u64> {
        Ok(self
            .meta("history_cursor")
            .await?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// Stores one page of the revision feed and moves the history cursor, together.
    pub async fn add_history(&self, revisions: &[Revision], cursor: u64) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        for r in revisions {
            let (body, name, mtime_ns, content) = match &r.body {
                Body::Live {
                    name,
                    mtime_ns,
                    content,
                } => (
                    "live",
                    Some(name.as_str()),
                    Some(*mtime_ns),
                    content.as_ref(),
                ),
                Body::Deleted => ("deleted", None, None, None),
                Body::Unreadable => ("unreadable", None, None, None),
            };
            sqlx::query(
                "INSERT OR REPLACE INTO history (seq, entry_id, rev, parent_id, kind, body, name, \
                 mtime_ns, size, exec, chunks, saved_at, device_id) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.seq as i64)
            .bind(&r.id.as_bytes()[..])
            .bind(r.rev as i64)
            .bind(&r.parent.as_bytes()[..])
            .bind(kind_str(r.kind))
            .bind(body)
            .bind(name)
            .bind(mtime_ns)
            .bind(content.map(|c| c.size as i64))
            .bind(content.map(|c| c.exec))
            .bind(content.map(|c| chunks_json(&c.chunks)))
            .bind(r.saved_at)
            .bind(r.device.map(|d| d.as_bytes().to_vec()))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'history_cursor'")
            .bind(cursor.to_string())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    /// Every revision this computer has fetched, in the order they were saved.
    pub async fn history(&self) -> Result<Vec<Revision>> {
        let mut revisions = Vec::new();
        let mut after = -1i64;
        loop {
            // A page at a time: every row of a large history held at once takes several
            // times the memory of the revisions they become, and the allocator keeps it.
            let rows = sqlx::query(
                "SELECT seq, entry_id, rev, parent_id, kind, body, name, mtime_ns, size, exec, \
                 chunks, saved_at, device_id FROM history WHERE seq > ? ORDER BY seq LIMIT ?",
            )
            .bind(after)
            .bind(HISTORY_PAGE)
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
            for row in &rows {
                revisions.push(revision_of(row)?);
            }
            match rows.last() {
                Some(last) if rows.len() as i64 == HISTORY_PAGE => {
                    after = last.try_get::<i64, _>("seq").map_err(db_error)?;
                }
                _ => return Ok(revisions),
            }
        }
    }
}

fn revision_of(row: &SqliteRow) -> Result<Revision> {
    let get_i64 = |column: &str| row.try_get::<i64, _>(column).map_err(db_error);
    let kind = kind_of(&row.try_get::<String, _>("kind").map_err(db_error)?)?;
    let body = match row.try_get::<String, _>("body").map_err(db_error)?.as_str() {
        "live" => Body::Live {
            name: row.try_get("name").map_err(db_error)?,
            mtime_ns: get_i64("mtime_ns")?,
            content: match kind {
                EntryKind::Dir => None,
                EntryKind::File => Some(Content {
                    size: get_i64("size")? as u64,
                    exec: row.try_get("exec").map_err(db_error)?,
                    chunks: chunks_of(&row.try_get::<String, _>("chunks").map_err(db_error)?)?,
                }),
            },
        },
        "deleted" => Body::Deleted,
        _ => Body::Unreadable,
    };
    let device: Option<Vec<u8>> = row.try_get("device_id").map_err(db_error)?;
    Ok(Revision {
        seq: get_i64("seq")? as u64,
        id: id_of(row, "entry_id")?,
        rev: get_i64("rev")? as u64,
        parent: id_of(row, "parent_id")?,
        kind,
        saved_at: get_i64("saved_at")?,
        device: device
            .map(|d| d.try_into().map(DeviceId::from_bytes))
            .transpose()
            .map_err(|_| db_error("bad device id"))?,
        body,
    })
}

async fn write_synced(conn: &mut SqliteConnection, synced: &SyncedNode) -> Result<()> {
    let n = &synced.node;
    let (size, exec, chunks) = match &n.content {
        Some(c) => (c.size, c.exec, chunks_json(&c.chunks)),
        None => (0, false, "[]".to_owned()),
    };
    let fp = synced.fingerprint;
    sqlx::query(
        "INSERT OR REPLACE INTO synced (entry_id, parent_id, name, kind, rev, mtime_ns, size, exec, \
         chunks, fp_size, fp_mtime_ns, fp_inode, pending_inode) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&n.id.as_bytes()[..])
    .bind(&n.parent.as_bytes()[..])
    .bind(&n.name)
    .bind(kind_str(n.kind))
    .bind(synced.rev as i64)
    .bind(n.mtime_ns)
    .bind(size as i64)
    .bind(exec)
    .bind(chunks)
    .bind(fp.map(|f| f.size as i64))
    .bind(fp.map(|f| f.mtime_ns))
    .bind(fp.map(|f| f.inode as i64))
    .bind(synced.pending_inode.map(|i| i as i64))
    .execute(conn)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn put_remote(
    tx: &mut sqlx::Transaction<'static, sqlx::Sqlite>,
    row: &RemoteRow,
) -> Result<()> {
    let (id, parent, name, kind, rev, deleted, unreadable, mtime, size, exec, chunks) = match row {
        RemoteRow::Live(r) => {
            let n = &r.node;
            let (size, exec, chunks) = match &n.content {
                Some(c) => (c.size, c.exec, chunks_json(&c.chunks)),
                None => (0, false, "[]".to_owned()),
            };
            (
                n.id,
                n.parent,
                n.name.clone(),
                n.kind,
                r.rev,
                false,
                false,
                n.mtime_ns,
                size,
                exec,
                chunks,
            )
        }
        RemoteRow::Deleted { id, rev } => (
            *id,
            EntryId::ROOT,
            String::new(),
            EntryKind::File,
            *rev,
            true,
            false,
            0,
            0,
            false,
            "[]".to_owned(),
        ),
        RemoteRow::Unreadable { id, rev } => (
            *id,
            EntryId::ROOT,
            String::new(),
            EntryKind::File,
            *rev,
            false,
            true,
            0,
            0,
            false,
            "[]".to_owned(),
        ),
    };
    sqlx::query(
        "INSERT OR REPLACE INTO remote (entry_id, parent_id, name, kind, rev, deleted, unreadable, \
         mtime_ns, size, exec, chunks) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id.as_bytes()[..])
    .bind(&parent.as_bytes()[..])
    .bind(name)
    .bind(kind_str(kind))
    .bind(rev as i64)
    .bind(deleted)
    .bind(unreadable)
    .bind(mtime)
    .bind(size as i64)
    .bind(exec)
    .bind(chunks)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: u8, name: &str) -> Node {
        Node {
            id: EntryId::from_bytes([id; 16]),
            parent: EntryId::ROOT,
            name: name.into(),
            kind: EntryKind::File,
            mtime_ns: 1_000,
            content: Some(Content {
                size: 5,
                exec: true,
                chunks: vec![ChunkRef {
                    id: ChunkId::from_bytes([9; 32]),
                    encrypted_len: 63,
                }],
            }),
        }
    }

    #[tokio::test]
    async fn a_history_of_several_pages_comes_back_whole_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("state.db")).await.unwrap();
        // More than two pages, with a gap in the sequence values and the page size exactly
        // reached once.
        let count = 2 * HISTORY_PAGE as u64 + 7;
        let revisions: Vec<Revision> = (0..count)
            .map(|n| Revision {
                seq: 3 * n + 1,
                id: EntryId::from_bytes([(n % 250) as u8 + 1; 16]),
                rev: n,
                parent: EntryId::ROOT,
                kind: EntryKind::File,
                saved_at: n as i64,
                device: None,
                body: Body::Deleted,
            })
            .collect();
        state.add_history(&revisions, 3 * count).await.unwrap();
        assert_eq!(state.history().await.unwrap(), revisions);

        let exact: Vec<Revision> = revisions[..HISTORY_PAGE as usize].to_vec();
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("state.db")).await.unwrap();
        state.add_history(&exact, 1).await.unwrap();
        assert_eq!(state.history().await.unwrap(), exact);
    }
    #[tokio::test]
    async fn create_reopen_and_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let state = State::open(&path).await.unwrap();
        assert_eq!(state.cursor().await.unwrap(), 0);
        assert!(!state.has_synced().await.unwrap());

        let synced = SyncedNode {
            node: file(1, "a.txt"),
            rev: 3,
            fingerprint: Some(Fingerprint {
                size: 5,
                mtime_ns: 1_000,
                inode: 42,
            }),
            pending_inode: Some(43),
        };
        state.put_synced(&synced).await.unwrap();
        let live = RemoteNode {
            node: file(1, "a.txt"),
            rev: 4,
        };
        state
            .apply_page(
                &[
                    RemoteRow::Live(live.clone()),
                    RemoteRow::Deleted {
                        id: EntryId::from_bytes([2; 16]),
                        rev: 2,
                    },
                    RemoteRow::Unreadable {
                        id: EntryId::from_bytes([3; 16]),
                        rev: 1,
                    },
                ],
                17,
            )
            .await
            .unwrap();
        state.close().await;

        let state = State::open(&path).await.unwrap();
        assert_eq!(state.cursor().await.unwrap(), 17);
        assert!(state.has_synced().await.unwrap());
        assert_eq!(state.synced().await.unwrap()[&synced.node.id], synced);
        let remote = state.remote().await.unwrap();
        assert_eq!(remote.live[&live.node.id], live);
        assert!(remote.deleted.contains(&EntryId::from_bytes([2; 16])));
        assert!(remote.unreadable.contains(&EntryId::from_bytes([3; 16])));

        state.remove_synced(synced.node.id).await.unwrap();
        assert!(state.synced().await.unwrap().is_empty());
        state.set_meta("folder_identity", "1:2").await.unwrap();
        assert_eq!(
            state.meta("folder_identity").await.unwrap().as_deref(),
            Some("1:2")
        );
    }
}
