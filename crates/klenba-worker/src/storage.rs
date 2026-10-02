//! A namespace's storage on its Durable Object's SQLite: the server's tables, without
//! `namespace_id`, since the object is the namespace. Transactions and calls are as
//! [`crate::sql`] says.

use std::collections::HashMap;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};
use klenba_protocol::DeviceId;
use worker::SqlStorageValue as V;

use klenba_protocol::export::{ExportedChunk, ExportedEntry, ExportedRevision, NamespaceExport};
use klenba_rules::blob::BlobName;
use klenba_rules::store::{
    BATCH, EntryRow, NamespaceStore, NamespaceTx, RevisionRow, StoreResult, json_ids,
    json_revision_keys,
};

use crate::sql::{Row, Sql, SqlTx, blob, err, int, text};

/// The namespace schema's migrations, oldest first: append, never change one.
pub const MIGRATIONS: &[&[&str]] = &[SCHEMA_1];

/// The first version. `IF NOT EXISTS` throughout, as objects made before versions were
/// recorded already have these tables.
const SCHEMA_1: &[&str] = &[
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

/// A namespace's storage: the object's SQLite.
#[derive(Clone)]
pub struct DoStore(pub Sql);

/// A transaction on the namespace.
pub struct DoTx(SqlTx);

impl NamespaceStore for DoStore {
    type Tx = DoTx;

    // The namespace is the object itself, so `_ns` only says which one the caller meant.
    async fn read_namespace(&self, _ns: NamespaceId) -> StoreResult<DoTx> {
        Ok(DoTx(self.0.tx()))
    }

    async fn write_namespace(&self, _ns: NamespaceId) -> StoreResult<DoTx> {
        Ok(DoTx(self.0.tx()))
    }
}

fn kind_str(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
    }
}

fn kind(r: &Row, i: usize) -> StoreResult<EntryKind> {
    match r.text(i)?.as_deref() {
        Some("file") => Ok(EntryKind::File),
        Some("dir") => Ok(EntryKind::Dir),
        other => Err(err(format!("unknown kind {other:?}"))),
    }
}

const ENTRY_COLUMNS: &str = "entry_id, parent_id, kind, name_tag, rev, deleted, seq";
const REVISION_COLUMNS: &str = "entry_id, rev, seq, parent_id, kind, name_tag, deleted, \
                                encrypted_metadata, device_id, created_at";

fn entry_row(r: &Row) -> StoreResult<EntryRow> {
    Ok(EntryRow {
        entry_id: EntryId::from_bytes(r.bytes(0)?),
        parent_id: EntryId::from_bytes(r.bytes(1)?),
        kind: kind(r, 2)?,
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
        kind: kind(r, 4)?,
        name_tag: NameTag::from_bytes(r.bytes(5)?),
        deleted: r.int(6)? != 0,
        encrypted_metadata: r.vec(7)?,
        device_id: r.opt_bytes(8)?.map(DeviceId::from_bytes),
        created_at: r.int(9)?,
        chunks,
    })
}

impl DoTx {
    fn chunks_of(&mut self, entry: EntryId, rev: u64) -> StoreResult<Vec<ChunkRef>> {
        self.0
            .rows(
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

/// Rows of `entry_id, rev, chunk_id, encrypted_len`, in order, by revision.
fn chunks_by_revision(rows: &[Row]) -> StoreResult<HashMap<(EntryId, u64), Vec<ChunkRef>>> {
    let mut chunks: HashMap<(EntryId, u64), Vec<ChunkRef>> = HashMap::new();
    for row in rows {
        chunks
            .entry((EntryId::from_bytes(row.bytes(0)?), row.uint(1)?))
            .or_default()
            .push(ChunkRef {
                id: ChunkId::from_bytes(row.bytes(2)?),
                encrypted_len: u32::try_from(row.uint(3)?).map_err(err)?,
            });
    }
    Ok(chunks)
}

/// For the import from a home server (`crate::import`): what `NamespaceTx` does not set.
impl DoTx {
    /// The namespace's sequence value and usage, as the home server had them.
    pub fn set_state(&mut self, seq: u64, usage_bytes: u64) -> StoreResult<()> {
        self.0.write(
            "UPDATE state SET seq = ?, usage_bytes = ?",
            vec![int(seq), int(usage_bytes)],
        )
    }

    pub fn set_referenced(&mut self, id: ChunkId, referenced: bool) -> StoreResult<()> {
        self.0.write(
            "UPDATE chunks SET referenced = ? WHERE chunk_id = ?",
            vec![V::Integer(i64::from(referenced)), blob(id.as_bytes())],
        )
    }

    /// Every row the namespace holds, in the order the home server's export lists them.
    pub fn export_rows(&mut self, id: NamespaceId) -> StoreResult<NamespaceExport> {
        let state = self
            .0
            .row("SELECT seq, usage_bytes FROM state WHERE id = 1", vec![])?
            .ok_or_else(|| err("the namespace has no state row"))?;
        let entries = self
            .0
            .rows(
                &format!("SELECT {ENTRY_COLUMNS} FROM entries ORDER BY seq"),
                vec![],
            )?
            .iter()
            .map(|r| {
                let e = entry_row(r)?;
                Ok(ExportedEntry {
                    entry_id: e.entry_id,
                    parent_id: e.parent_id,
                    kind: e.kind,
                    name_tag: e.name_tag,
                    rev: e.rev,
                    deleted: e.deleted,
                    seq: e.seq,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let rows = self.0.rows(
            &format!("SELECT {REVISION_COLUMNS} FROM revisions ORDER BY seq"),
            vec![],
        )?;
        let mut revisions = Vec::new();
        for r in &rows {
            let (entry, rev) = (EntryId::from_bytes(r.bytes(0)?), r.uint(1)?);
            let chunks = self.chunks_of(entry, rev)?;
            let rv = revision_row(r, chunks)?;
            revisions.push(ExportedRevision {
                entry_id: rv.entry_id,
                rev: rv.rev,
                seq: rv.seq,
                parent_id: rv.parent_id,
                kind: rv.kind,
                name_tag: rv.name_tag,
                deleted: rv.deleted,
                encrypted_metadata: rv.encrypted_metadata,
                device_id: rv.device_id,
                created_at: rv.created_at,
                chunks: rv.chunks.into_iter().map(Into::into).collect(),
            });
        }
        let chunks = self
            .0
            .rows(
                "SELECT chunk_id, size, created_at, blob_name, referenced FROM chunks \
                 ORDER BY chunk_id",
                vec![],
            )?
            .iter()
            .map(|r| {
                Ok(ExportedChunk {
                    id: ChunkId::from_bytes(r.bytes(0)?),
                    size: r.uint(1)?,
                    created_at: r.int(2)?,
                    blob_name: r.text(3)?,
                    referenced: r.int(4)? != 0,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(NamespaceExport {
            id,
            seq: state.uint(0)?,
            usage_bytes: state.uint(1)?,
            entries,
            revisions,
            chunks,
        })
    }
}

impl NamespaceTx for DoTx {
    async fn commit(self) -> StoreResult<()> {
        self.0.commit();
        Ok(())
    }

    async fn entry(&mut self, entry: EntryId) -> StoreResult<Option<EntryRow>> {
        self.0
            .row(
                &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE entry_id = ?"),
                vec![blob(entry.as_bytes())],
            )?
            .map(|r| entry_row(&r))
            .transpose()
    }

    async fn revision(&mut self, entry: EntryId, rev: u64) -> StoreResult<Option<RevisionRow>> {
        let Some(row) = self.0.row(
            &format!("SELECT {REVISION_COLUMNS} FROM revisions WHERE entry_id = ? AND rev = ?"),
            vec![blob(entry.as_bytes()), int(rev)],
        )?
        else {
            return Ok(None);
        };
        let chunks = self.chunks_of(entry, rev)?;
        Ok(Some(revision_row(&row, chunks)?))
    }

    async fn revisions_for(
        &mut self,
        keys: &[(EntryId, u64)],
    ) -> StoreResult<HashMap<(EntryId, u64), RevisionRow>> {
        let mut found = HashMap::new();
        for batch in keys.chunks(BATCH) {
            let keys = json_revision_keys(batch);
            let rows = self.0.rows(
                &format!(
                    "SELECT {REVISION_COLUMNS} FROM revisions JOIN json_each(?) k \
                     ON entry_id = unhex(json_extract(k.value, '$[0]')) \
                     AND rev = json_extract(k.value, '$[1]')"
                ),
                vec![text(&keys)],
            )?;
            let chunk_rows = self.0.rows(
                "SELECT c.entry_id, c.rev, c.chunk_id, c.encrypted_len FROM revision_chunks c \
                 JOIN json_each(?) k ON c.entry_id = unhex(json_extract(k.value, '$[0]')) \
                 AND c.rev = json_extract(k.value, '$[1]') ORDER BY c.entry_id, c.rev, c.position",
                vec![text(&keys)],
            )?;
            let mut chunks = chunks_by_revision(&chunk_rows)?;
            for row in &rows {
                let key = (EntryId::from_bytes(row.bytes(0)?), row.uint(1)?);
                let revision = revision_row(row, chunks.remove(&key).unwrap_or_default())?;
                found.insert(key, revision);
            }
        }
        Ok(found)
    }

    async fn live_child_exists(&mut self, parent: EntryId) -> StoreResult<bool> {
        let row = self.0.row(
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
        let row = self.0.row(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE parent_id = ?1 AND name_tag = ?2 \
             AND deleted = 0 AND (?3 IS NULL OR entry_id != ?3))",
            vec![blob(parent.as_bytes()), blob(name_tag.as_bytes()), except],
        )?;
        Ok(row.map(|r| r.int(0)).transpose()?.unwrap_or(0) != 0)
    }

    async fn next_seq(&mut self) -> StoreResult<u64> {
        self.0
            .write("UPDATE state SET seq = seq + 1 WHERE id = 1", vec![])?;
        self.seq().await
    }

    async fn seq(&mut self) -> StoreResult<u64> {
        let row = self.0.row("SELECT seq FROM state WHERE id = 1", vec![])?;
        Ok(row.map(|r| r.uint(0)).transpose()?.unwrap_or(0))
    }

    async fn put_entry(&mut self, entry: &EntryRow) -> StoreResult<()> {
        self.0.write(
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
        self.0.write(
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
            self.0.write(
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
            self.0.write(
                "UPDATE chunks SET referenced = 1 WHERE chunk_id = ?",
                vec![blob(chunk.id.as_bytes())],
            )?;
        }
        Ok(())
    }

    async fn changed_entries(&mut self, since: u64, limit: u32) -> StoreResult<Vec<EntryRow>> {
        self.0
            .rows(
                &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE seq > ? ORDER BY seq LIMIT ?"),
                vec![int(since), int(u64::from(limit))],
            )?
            .iter()
            .map(entry_row)
            .collect()
    }

    async fn revisions_since(&mut self, since: u64, limit: u32) -> StoreResult<Vec<RevisionRow>> {
        let rows = self.0.rows(
            &format!("SELECT {REVISION_COLUMNS} FROM revisions WHERE seq > ? ORDER BY seq LIMIT ?"),
            vec![int(since), int(u64::from(limit))],
        )?;
        let Some(last) = rows.last() else {
            return Ok(Vec::new());
        };
        // The page's chunks in one query.
        let chunk_rows = self.0.rows(
            "SELECT c.entry_id, c.rev, c.chunk_id, c.encrypted_len FROM revision_chunks c \
             JOIN revisions r ON r.entry_id = c.entry_id AND r.rev = c.rev \
             WHERE r.seq > ? AND r.seq <= ? ORDER BY c.entry_id, c.rev, c.position",
            vec![int(since), int(last.uint(2)?)],
        )?;
        let mut chunks = chunks_by_revision(&chunk_rows)?;
        rows.iter()
            .map(|row| {
                let key = (EntryId::from_bytes(row.bytes(0)?), row.uint(1)?);
                revision_row(row, chunks.remove(&key).unwrap_or_default())
            })
            .collect()
    }

    async fn chunk_sizes(&mut self, ids: &[ChunkId]) -> StoreResult<HashMap<ChunkId, u64>> {
        let mut sizes = HashMap::new();
        for batch in ids.chunks(BATCH) {
            for row in self.0.rows(
                "SELECT chunk_id, size FROM chunks \
                 WHERE chunk_id IN (SELECT unhex(value) FROM json_each(?))",
                vec![text(&json_ids(batch))],
            )? {
                sizes.insert(ChunkId::from_bytes(row.bytes(0)?), row.uint(1)?);
            }
        }
        Ok(sizes)
    }

    async fn chunk_name(&mut self, id: ChunkId) -> StoreResult<Option<BlobName>> {
        let row = self.0.row(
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
        self.0.write(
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
        self.0.write(
            "DELETE FROM chunks WHERE chunk_id = ?",
            vec![blob(id.as_bytes())],
        )
    }

    async fn unreferenced_chunks(
        &mut self,
        created_before: i64,
    ) -> StoreResult<Vec<(ChunkId, u64, BlobName)>> {
        self.0.rows(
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
        self.0.write(
            "UPDATE state SET usage_bytes = MAX(0, usage_bytes + ?) WHERE id = 1",
            vec![V::Integer(delta)],
        )
    }

    async fn usage(&mut self) -> StoreResult<u64> {
        let row = self
            .0
            .row("SELECT usage_bytes FROM state WHERE id = 1", vec![])?;
        Ok(row.map(|r| r.uint(0)).transpose()?.unwrap_or(0))
    }
}
