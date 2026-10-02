//! Commits: each operation checked against the namespace's current state and the tree
//! rules, then written, all in one write transaction.

use klenba_core::EntryId;
use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef as CoreChunkRef;
use klenba_protocol::limits::{MAX_CHUNKS_PER_OP, MAX_ENCRYPTED_METADATA, MAX_OPS_PER_COMMIT};
use klenba_protocol::{ChunkRef, ConflictCode, DeviceId, EntryState, Op, OpResult};

use super::Namespace;
use crate::blob::BlobStore;
use crate::error::{ApiError, ApiResult};
use crate::notify::Notifier;
use crate::store::{EntryRow, NamespaceStore, NamespaceTx, RevisionRow, StoreError, StoreResult};

/// Deeper than any real tree; a guard against looping on a corrupt one.
const MAX_DEPTH: usize = 10_000;

impl<S: NamespaceStore, B: BlobStore, N: Notifier> Namespace<S, B, N> {
    /// Applies `ops` in order in one write transaction; each succeeds or fails on its
    /// own. Wakes whoever waits on the namespace once they are committed.
    pub async fn commit(&self, device: DeviceId, ops: &[Op], now: i64) -> ApiResult<Vec<OpResult>> {
        if ops.len() > MAX_OPS_PER_COMMIT {
            return Err(ApiError::malformed(format!(
                "at most {MAX_OPS_PER_COMMIT} operations per commit"
            )));
        }
        if ops
            .iter()
            .filter_map(Op::encrypted_metadata)
            .any(|m| m.len() > MAX_ENCRYPTED_METADATA)
        {
            return Err(ApiError::malformed(format!(
                "encrypted metadata is limited to {MAX_ENCRYPTED_METADATA} bytes"
            )));
        }
        if ops.iter().any(|op| op.chunks().len() > MAX_CHUNKS_PER_OP) {
            return Err(ApiError::malformed(format!(
                "at most {MAX_CHUNKS_PER_OP} chunks per operation"
            )));
        }
        let mut tx = self.store.write_namespace(self.id).await?;
        let mut results = Vec::with_capacity(ops.len());
        for op in ops {
            results.push(apply(&mut tx, device, op, now).await?);
        }
        tx.commit().await?;
        let last_seq = results
            .iter()
            .filter_map(|r| match r {
                OpResult::Ok { seq, .. } => Some(*seq),
                OpResult::Conflict { .. } => None,
            })
            .max();
        if let Some(seq) = last_seq {
            self.notifier.publish(self.id, seq);
        }
        Ok(results)
    }
}

/// The entry's current state as clients see it.
pub async fn entry_state<T: NamespaceTx>(
    tx: &mut T,
    entry: EntryId,
) -> StoreResult<Option<EntryState>> {
    let Some(row) = tx.entry(entry).await? else {
        return Ok(None);
    };
    let revision = tx.revision(entry, row.rev).await?;
    Ok(Some(to_state(&row, revision)))
}

pub(super) fn to_state(row: &EntryRow, revision: Option<RevisionRow>) -> EntryState {
    let (encrypted_metadata, chunks) = match revision {
        Some(r) => (
            r.encrypted_metadata,
            r.chunks.into_iter().map(Into::into).collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    EntryState {
        entry_id: row.entry_id,
        parent_id: row.parent_id,
        kind: row.kind,
        name_tag: row.name_tag,
        rev: row.rev,
        deleted: row.deleted,
        encrypted_metadata,
        chunks,
    }
}

/// Why an operation cannot be applied, found before anything is written.
struct Refused(ConflictCode);

type Check<T> = Result<T, Refused>;

async fn apply<T: NamespaceTx>(
    tx: &mut T,
    device: DeviceId,
    op: &Op,
    now: i64,
) -> StoreResult<OpResult> {
    let entry_id = op.entry_id();
    match check_and_write(tx, device, op, now).await? {
        Ok(result) => Ok(result),
        Err(Refused(code)) => Ok(OpResult::Conflict {
            code,
            current: entry_state(tx, entry_id).await?,
        }),
    }
}

async fn check_and_write<T: NamespaceTx>(
    tx: &mut T,
    device: DeviceId,
    op: &Op,
    now: i64,
) -> StoreResult<Check<OpResult>> {
    macro_rules! check {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(refused) => return Ok(Err(refused)),
            }
        };
    }

    let (row, metadata, chunks) = match op {
        Op::Create {
            entry_id,
            parent_id,
            kind,
            name_tag,
            encrypted_metadata,
            chunks,
        } => {
            // The root always exists, though it has no row.
            if *entry_id == EntryId::ROOT || tx.entry(*entry_id).await?.is_some() {
                return Ok(Err(Refused(ConflictCode::Exists)));
            }
            check!(parent_is_live_folder(tx, *parent_id).await?);
            check!(name_free(tx, *parent_id, *name_tag, None).await?);
            let chunks = check!(chunks_valid(tx, *kind, chunks).await?);
            let row = EntryRow {
                entry_id: *entry_id,
                parent_id: *parent_id,
                kind: *kind,
                name_tag: *name_tag,
                rev: 1,
                deleted: false,
                seq: 0,
            };
            (row, encrypted_metadata.clone(), chunks)
        }
        Op::Update {
            entry_id,
            base_rev,
            kind,
            encrypted_metadata,
            chunks,
        } => {
            let current = check!(current_live(tx, *entry_id, *base_rev).await?);
            check!(same_kind(&current, *kind));
            let chunks = check!(chunks_valid(tx, current.kind, chunks).await?);
            let row = EntryRow {
                rev: current.rev + 1,
                ..current
            };
            (row, encrypted_metadata.clone(), chunks)
        }
        Op::Move {
            entry_id,
            base_rev,
            kind,
            parent_id,
            name_tag,
            encrypted_metadata,
        } => {
            let current = check!(current_live(tx, *entry_id, *base_rev).await?);
            check!(same_kind(&current, *kind));
            check!(parent_is_live_folder(tx, *parent_id).await?);
            check!(no_cycle(tx, *entry_id, *parent_id).await?);
            check!(name_free(tx, *parent_id, *name_tag, Some(*entry_id)).await?);
            // Moving does not change content: the chunks carry over. A live entry without
            // its current revision is a damaged store, not an empty file.
            let chunks = tx
                .revision(*entry_id, current.rev)
                .await?
                .ok_or_else(|| {
                    StoreError::new(format!(
                        "entry {entry_id} has no row for its revision {}",
                        current.rev
                    ))
                })?
                .chunks;
            let row = EntryRow {
                parent_id: *parent_id,
                name_tag: *name_tag,
                rev: current.rev + 1,
                ..current
            };
            (row, encrypted_metadata.clone(), chunks)
        }
        Op::Delete { entry_id, base_rev } => {
            let current = check!(current_live(tx, *entry_id, *base_rev).await?);
            if current.kind == EntryKind::Dir && tx.live_child_exists(*entry_id).await? {
                return Ok(Err(Refused(ConflictCode::NotEmpty)));
            }
            let row = EntryRow {
                rev: current.rev + 1,
                deleted: true,
                ..current
            };
            (row, Vec::new(), Vec::new())
        }
    };

    let seq = tx.next_seq().await?;
    let row = EntryRow { seq, ..row };
    tx.put_entry(&row).await?;
    tx.insert_revision(&RevisionRow {
        entry_id: row.entry_id,
        rev: row.rev,
        seq,
        parent_id: row.parent_id,
        kind: row.kind,
        name_tag: row.name_tag,
        deleted: row.deleted,
        encrypted_metadata: metadata,
        device_id: Some(device),
        created_at: now,
        chunks,
    })
    .await?;
    Ok(Ok(OpResult::Ok { rev: row.rev, seq }))
}

/// The entry, if it exists, is live, and is at `base_rev`.
async fn current_live<T: NamespaceTx>(
    tx: &mut T,
    entry: EntryId,
    base_rev: u64,
) -> StoreResult<Check<EntryRow>> {
    Ok(match tx.entry(entry).await? {
        None => Err(Refused(ConflictCode::NotFound)),
        Some(e) if e.deleted => Err(Refused(ConflictCode::Deleted)),
        Some(e) if e.rev != base_rev => Err(Refused(ConflictCode::Stale)),
        Some(e) => Ok(e),
    })
}

fn same_kind(current: &EntryRow, claimed: EntryKind) -> Check<()> {
    if current.kind == claimed {
        Ok(())
    } else {
        Err(Refused(ConflictCode::KindChanged))
    }
}

async fn parent_is_live_folder<T: NamespaceTx>(
    tx: &mut T,
    parent: EntryId,
) -> StoreResult<Check<()>> {
    if parent == EntryId::ROOT {
        return Ok(Ok(()));
    }
    Ok(match tx.entry(parent).await? {
        None => Err(Refused(ConflictCode::ParentMissing)),
        Some(p) if p.deleted => Err(Refused(ConflictCode::ParentMissing)),
        Some(p) if p.kind != EntryKind::Dir => Err(Refused(ConflictCode::ParentNotFolder)),
        Some(_) => Ok(()),
    })
}

async fn name_free<T: NamespaceTx>(
    tx: &mut T,
    parent: EntryId,
    name_tag: klenba_core::NameTag,
    except: Option<EntryId>,
) -> StoreResult<Check<()>> {
    Ok(if tx.name_tag_taken(parent, name_tag, except).await? {
        Err(Refused(ConflictCode::NameTaken))
    } else {
        Ok(())
    })
}

/// Moving `entry` under `new_parent` must not put it inside itself.
async fn no_cycle<T: NamespaceTx>(
    tx: &mut T,
    entry: EntryId,
    new_parent: EntryId,
) -> StoreResult<Check<()>> {
    let mut current = new_parent;
    for _ in 0..MAX_DEPTH {
        if current == entry {
            return Ok(Err(Refused(ConflictCode::Cycle)));
        }
        if current == EntryId::ROOT {
            return Ok(Ok(()));
        }
        match tx.entry(current).await? {
            Some(e) => current = e.parent_id,
            None => return Ok(Ok(())),
        }
    }
    Ok(Err(Refused(ConflictCode::Cycle)))
}

async fn chunks_valid<T: NamespaceTx>(
    tx: &mut T,
    kind: EntryKind,
    chunks: &[ChunkRef],
) -> StoreResult<Check<Vec<CoreChunkRef>>> {
    if kind == EntryKind::Dir {
        return Ok(if chunks.is_empty() {
            Ok(Vec::new())
        } else {
            Err(Refused(ConflictCode::FolderHasChunks))
        });
    }
    let ids: Vec<_> = chunks.iter().map(|c| c.id).collect();
    let stored = tx.chunk_sizes(&ids).await?;
    let all_present = chunks
        .iter()
        .all(|c| stored.get(&c.id) == Some(&u64::from(c.len)));
    Ok(if all_present {
        Ok(chunks.iter().copied().map(Into::into).collect())
    } else {
        Err(Refused(ConflictCode::MissingChunks))
    })
}
