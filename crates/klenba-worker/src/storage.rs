//! A namespace's storage on its Durable Object's SQLite: the server's tables, without
//! `namespace_id`, since the object is the namespace.
//!
//! A Durable Object cannot run `BEGIN`, so a transaction here is a pass-through, and a
//! call is the unit of atomicity (`klenba_rules::store`, "Per transaction, or per
//! call"): [`crate::call::in_call`] runs each coarse call inside `storage.transaction()`,
//! which rolls back when it fails. A transaction that wrote and was dropped without
//! `commit` marks its call as failed, so it rolls back too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};
use klenba_protocol::DeviceId;
use worker::{SqlStorage, SqlStorageValue as V};

use klenba_rules::blob::BlobName;
use klenba_rules::store::{
    EntryRow, NamespaceStore, NamespaceTx, RevisionRow, StoreError, StoreResult,
};

pub const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS state (id INTEGER PRIMARY KEY CHECK (id = 1), \
     seq INTEGER NOT NULL, usage_bytes INTEGER NOT NULL)",
    "INSERT OR IGNORE INTO state (id, seq, usage_bytes) VALUES (1, 0, 0)",
    "CREATE TABLE IF NOT EXISTS entries (entry_id BLOB PRIMARY KEY, parent_id BLOB NOT NULL, \
     kind TEXT NOT NULL, name_tag BLOB NOT NULL, rev INTEGER NOT NULL, \
     deleted INTEGER NOT NULL, seq INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS entries_live_names ON entries (parent_id, name_tag) \
     WHERE deleted = 0",
    "CREATE INDEX IF NOT EXISTS entries_seq ON entries (seq)",
    "CREATE TABLE IF NOT EXISTS revisions (entry_id BLOB NOT NULL, rev INTEGER NOT NULL, \
     seq INTEGER NOT NULL, parent_id BLOB NOT NULL, kind TEXT NOT NULL, \
     name_tag BLOB NOT NULL, deleted INTEGER NOT NULL, encrypted_metadata BLOB NOT NULL, \
     device_id BLOB, created_at INTEGER NOT NULL, PRIMARY KEY (entry_id, rev))",
    "CREATE UNIQUE INDEX IF NOT EXISTS revisions_seq ON revisions (seq)",
    "CREATE TABLE IF NOT EXISTS revision_chunks (entry_id BLOB NOT NULL, rev INTEGER NOT NULL, \
     position INTEGER NOT NULL, chunk_id BLOB NOT NULL, encrypted_len INTEGER NOT NULL, \
     PRIMARY KEY (entry_id, rev, position))",
    "CREATE TABLE IF NOT EXISTS chunks (chunk_id BLOB PRIMARY KEY, size INTEGER NOT NULL, \
     created_at INTEGER NOT NULL, blob_name TEXT, referenced INTEGER NOT NULL DEFAULT 0)",
];

fn err(e: impl std::fmt::Display) -> StoreError {
    StoreError::new(e.to_string())
}

/// What the transactions of one call did.
#[derive(Default)]
pub struct CallState {
    /// A transaction wrote and was dropped without committing: roll the call back.
    pub abandoned: bool,
}

/// A namespace's storage: the object's SQLite.
#[derive(Clone)]
pub struct DoStore {
    sql: SqlStorage,
    pub call: Arc<Mutex<CallState>>,
}

impl DoStore {
    pub fn new(sql: SqlStorage) -> DoStore {
        DoStore {
            sql,
            call: Arc::default(),
        }
    }
}

/// A transaction: statements run as they come, and the call they are part of commits or
/// rolls back as a whole.
pub struct DoTx {
    sql: SqlStorage,
    call: Arc<Mutex<CallState>>,
    wrote: bool,
    committed: bool,
}

impl Drop for DoTx {
    fn drop(&mut self) {
        if self.wrote && !self.committed {
            self.call.lock().expect("not poisoned").abandoned = true;
        }
    }
}

impl NamespaceStore for DoStore {
    type Tx = DoTx;

    // The namespace is the object itself, so `_ns` only says which one the caller meant.
    async fn read_namespace(&self, _ns: NamespaceId) -> StoreResult<DoTx> {
        Ok(self.tx())
    }

    async fn write_namespace(&self, _ns: NamespaceId) -> StoreResult<DoTx> {
        Ok(self.tx())
    }
}

impl DoStore {
    fn tx(&self) -> DoTx {
        DoTx {
            sql: self.sql.clone(),
            call: self.call.clone(),
            wrote: false,
            committed: false,
        }
    }
}

fn blob(bytes: &[u8]) -> V {
    V::Blob(bytes.to_vec())
}

fn int(value: u64) -> V {
    V::Integer(value as i64)
}

fn kind_str(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
    }
}

/// Reading one row's values by position.
struct Row(Vec<V>);

impl Row {
    fn bytes<const N: usize>(&self, i: usize) -> StoreResult<[u8; N]> {
        match &self.0[i] {
            V::Blob(b) => b
                .as_slice()
                .try_into()
                .map_err(|_| err(format!("column {i} is not {N} bytes"))),
            other => Err(err(format!("column {i} is {other:?}, not bytes"))),
        }
    }

    fn opt_bytes<const N: usize>(&self, i: usize) -> StoreResult<Option<[u8; N]>> {
        match &self.0[i] {
            V::Null => Ok(None),
            _ => self.bytes(i).map(Some),
        }
    }

    fn vec(&self, i: usize) -> StoreResult<Vec<u8>> {
        match &self.0[i] {
            V::Blob(b) => Ok(b.clone()),
            V::Null => Ok(Vec::new()),
            other => Err(err(format!("column {i} is {other:?}, not bytes"))),
        }
    }

    fn int(&self, i: usize) -> StoreResult<i64> {
        match &self.0[i] {
            V::Integer(n) => Ok(*n),
            V::Float(f) => Ok(*f as i64),
            V::Boolean(b) => Ok(i64::from(*b)),
            other => Err(err(format!("column {i} is {other:?}, not a number"))),
        }
    }

    fn uint(&self, i: usize) -> StoreResult<u64> {
        u64::try_from(self.int(i)?).map_err(|_| err(format!("column {i} is negative")))
    }

    fn text(&self, i: usize) -> StoreResult<Option<String>> {
        match &self.0[i] {
            V::String(s) => Ok(Some(s.clone())),
            V::Null => Ok(None),
            other => Err(err(format!("column {i} is {other:?}, not text"))),
        }
    }

    fn kind(&self, i: usize) -> StoreResult<EntryKind> {
        match self.text(i)?.as_deref() {
            Some("file") => Ok(EntryKind::File),
            Some("dir") => Ok(EntryKind::Dir),
            other => Err(err(format!("unknown kind {other:?}"))),
        }
    }
}

const ENTRY_COLUMNS: &str = "entry_id, parent_id, kind, name_tag, rev, deleted, seq";
const REVISION_COLUMNS: &str = "entry_id, rev, seq, parent_id, kind, name_tag, deleted, \
                                encrypted_metadata, device_id, created_at";

fn entry_row(r: &Row) -> StoreResult<EntryRow> {
    Ok(EntryRow {
        entry_id: EntryId::from_bytes(r.bytes(0)?),
        parent_id: EntryId::from_bytes(r.bytes(1)?),
        kind: r.kind(2)?,
        name_tag: NameTag::from_bytes(r.bytes(3)?),
        rev: r.uint(4)?,
        deleted: r.int(5)? != 0,
        seq: r.uint(6)?,
    })
}

fn revision_row(r: &Row, chunks: Vec<ChunkRef>) -> StoreResult<RevisionRow> {
    Ok(RevisionRow {
        entry_id: EntryId::from_bytes(r.bytes(0)?),
        rev: r.uint(1)?,
        seq: r.uint(2)?,
        parent_id: EntryId::from_bytes(r.bytes(3)?),
        kind: r.kind(4)?,
        name_tag: NameTag::from_bytes(r.bytes(5)?),
        deleted: r.int(6)? != 0,
        encrypted_metadata: r.vec(7)?,
        device_id: r.opt_bytes(8)?.map(DeviceId::from_bytes),
        created_at: r.int(9)?,
        chunks,
    })
}

impl DoTx {
    fn rows(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<Vec<Row>> {
        let cursor = self.sql.exec(query, bindings).map_err(err)?;
        cursor.raw().map(|row| row.map(Row).map_err(err)).collect()
    }

    fn row(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<Option<Row>> {
        Ok(self.rows(query, bindings)?.into_iter().next())
    }

    fn write(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<()> {
        self.wrote = true;
        self.sql.exec(query, bindings).map_err(err)?;
        Ok(())
    }

    fn chunks_of(&mut self, entry: EntryId, rev: u64) -> StoreResult<Vec<ChunkRef>> {
        self.rows(
            "SELECT chunk_id, encrypted_len FROM revision_chunks \
             WHERE entry_id = ? AND rev = ? ORDER BY position",
            vec![blob(entry.as_bytes()), int(rev)],
        )?
        .iter()
        .map(|r| {
            Ok(ChunkRef {
                id: ChunkId::from_bytes(r.bytes(0)?),
                encrypted_len: u32::try_from(r.uint(1)?).map_err(err)?,
            })
        })
        .collect()
    }
}

impl NamespaceTx for DoTx {
    async fn commit(&mut self) -> StoreResult<()> {
        self.committed = true;
        Ok(())
    }

    async fn entry(&mut self, entry: EntryId) -> StoreResult<Option<EntryRow>> {
        self.row(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE entry_id = ?"),
            vec![blob(entry.as_bytes())],
        )?
        .map(|r| entry_row(&r))
        .transpose()
    }

    async fn revision(&mut self, entry: EntryId, rev: u64) -> StoreResult<Option<RevisionRow>> {
        let Some(row) = self.row(
            &format!("SELECT {REVISION_COLUMNS} FROM revisions WHERE entry_id = ? AND rev = ?"),
            vec![blob(entry.as_bytes()), int(rev)],
        )?
        else {
            return Ok(None);
        };
        let chunks = self.chunks_of(entry, rev)?;
        Ok(Some(revision_row(&row, chunks)?))
    }

    async fn live_child_exists(&mut self, parent: EntryId) -> StoreResult<bool> {
        let row = self.row(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE parent_id = ? AND deleted = 0)",
            vec![blob(parent.as_bytes())],
        )?;
        Ok(row.map(|r| r.int(0)).transpose()?.unwrap_or(0) != 0)
    }

    async fn name_tag_taken(
        &mut self,
        parent: EntryId,
        name_tag: NameTag,
        except: Option<EntryId>,
    ) -> StoreResult<bool> {
        let except = except.map_or(V::Null, |e| blob(e.as_bytes()));
        let row = self.row(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE parent_id = ?1 AND name_tag = ?2 \
             AND deleted = 0 AND (?3 IS NULL OR entry_id != ?3))",
            vec![blob(parent.as_bytes()), blob(name_tag.as_bytes()), except],
        )?;
        Ok(row.map(|r| r.int(0)).transpose()?.unwrap_or(0) != 0)
    }

    async fn next_seq(&mut self) -> StoreResult<u64> {
        self.write("UPDATE state SET seq = seq + 1 WHERE id = 1", vec![])?;
        self.seq().await
    }

    async fn seq(&mut self) -> StoreResult<u64> {
        let row = self.row("SELECT seq FROM state WHERE id = 1", vec![])?;
        Ok(row.map(|r| r.uint(0)).transpose()?.unwrap_or(0))
    }

    async fn put_entry(&mut self, entry: &EntryRow) -> StoreResult<()> {
        self.write(
            "INSERT INTO entries (entry_id, parent_id, kind, name_tag, rev, deleted, seq) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (entry_id) DO UPDATE SET parent_id = excluded.parent_id, \
             kind = excluded.kind, name_tag = excluded.name_tag, rev = excluded.rev, \
             deleted = excluded.deleted, seq = excluded.seq",
            vec![
                blob(entry.entry_id.as_bytes()),
                blob(entry.parent_id.as_bytes()),
                V::String(kind_str(entry.kind).into()),
                blob(entry.name_tag.as_bytes()),
                int(entry.rev),
                V::Integer(i64::from(entry.deleted)),
                int(entry.seq),
            ],
        )
    }

    async fn insert_revision(&mut self, revision: &RevisionRow) -> StoreResult<()> {
        self.write(
            "INSERT INTO revisions (entry_id, rev, seq, parent_id, kind, name_tag, deleted, \
             encrypted_metadata, device_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                blob(revision.entry_id.as_bytes()),
                int(revision.rev),
                int(revision.seq),
                blob(revision.parent_id.as_bytes()),
                V::String(kind_str(revision.kind).into()),
                blob(revision.name_tag.as_bytes()),
                V::Integer(i64::from(revision.deleted)),
                blob(&revision.encrypted_metadata),
                revision.device_id.map_or(V::Null, |d| blob(d.as_bytes())),
                V::Integer(revision.created_at),
            ],
        )?;
        for (position, chunk) in revision.chunks.iter().enumerate() {
            self.write(
                "INSERT INTO revision_chunks (entry_id, rev, position, chunk_id, encrypted_len) \
                 VALUES (?, ?, ?, ?, ?)",
                vec![
                    blob(revision.entry_id.as_bytes()),
                    int(revision.rev),
                    int(position as u64),
                    blob(chunk.id.as_bytes()),
                    int(u64::from(chunk.encrypted_len)),
                ],
            )?;
            self.write(
                "UPDATE chunks SET referenced = 1 WHERE chunk_id = ?",
                vec![blob(chunk.id.as_bytes())],
            )?;
        }
        Ok(())
    }

    async fn changed_entries(&mut self, since: u64, limit: u32) -> StoreResult<Vec<EntryRow>> {
        self.rows(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE seq > ? ORDER BY seq LIMIT ?"),
            vec![int(since), int(u64::from(limit))],
        )?
        .iter()
        .map(entry_row)
        .collect()
    }

    async fn revisions_since(&mut self, since: u64, limit: u32) -> StoreResult<Vec<RevisionRow>> {
        let rows = self.rows(
            &format!("SELECT {REVISION_COLUMNS} FROM revisions WHERE seq > ? ORDER BY seq LIMIT ?"),
            vec![int(since), int(u64::from(limit))],
        )?;
        let mut revisions = Vec::with_capacity(rows.len());
        for row in &rows {
            let (entry, rev) = (EntryId::from_bytes(row.bytes(0)?), row.uint(1)?);
            let chunks = self.chunks_of(entry, rev)?;
            revisions.push(revision_row(row, chunks)?);
        }
        Ok(revisions)
    }

    async fn chunk_sizes(&mut self, ids: &[ChunkId]) -> StoreResult<HashMap<ChunkId, u64>> {
        let mut sizes = HashMap::new();
        for id in ids {
            if sizes.contains_key(id) {
                continue;
            }
            if let Some(row) = self.row(
                "SELECT size FROM chunks WHERE chunk_id = ?",
                vec![blob(id.as_bytes())],
            )? {
                sizes.insert(*id, row.uint(0)?);
            }
        }
        Ok(sizes)
    }

    async fn chunk_name(&mut self, id: ChunkId) -> StoreResult<Option<BlobName>> {
        let row = self.row(
            "SELECT blob_name FROM chunks WHERE chunk_id = ?",
            vec![blob(id.as_bytes())],
        )?;
        row.map(|r| Ok(BlobName::from_db(r.text(0)?))).transpose()
    }

    async fn insert_chunk(
        &mut self,
        id: ChunkId,
        size: u64,
        created_at: i64,
        name: &BlobName,
    ) -> StoreResult<()> {
        self.write(
            "INSERT INTO chunks (chunk_id, size, created_at, blob_name) VALUES (?, ?, ?, ?)",
            vec![
                blob(id.as_bytes()),
                int(size),
                V::Integer(created_at),
                name.as_db().map_or(V::Null, |n| V::String(n.to_owned())),
            ],
        )
    }

    async fn delete_chunk(&mut self, id: ChunkId) -> StoreResult<()> {
        self.write(
            "DELETE FROM chunks WHERE chunk_id = ?",
            vec![blob(id.as_bytes())],
        )
    }

    async fn unreferenced_chunks(
        &mut self,
        created_before: i64,
    ) -> StoreResult<Vec<(ChunkId, u64, BlobName)>> {
        self.rows(
            "SELECT chunk_id, size, blob_name FROM chunks WHERE referenced = 0 AND created_at < ?",
            vec![V::Integer(created_before)],
        )?
        .iter()
        .map(|r| {
            Ok((
                ChunkId::from_bytes(r.bytes(0)?),
                r.uint(1)?,
                BlobName::from_db(r.text(2)?),
            ))
        })
        .collect()
    }

    async fn add_usage(&mut self, delta: i64) -> StoreResult<()> {
        self.write(
            "UPDATE state SET usage_bytes = MAX(0, usage_bytes + ?) WHERE id = 1",
            vec![V::Integer(delta)],
        )
    }

    async fn usage(&mut self) -> StoreResult<u64> {
        let row = self.row("SELECT usage_bytes FROM state WHERE id = 1", vec![])?;
        Ok(row.map(|r| r.uint(0)).transpose()?.unwrap_or(0))
    }
}
