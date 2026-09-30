//! The sync rules: commits with conflict detection, tree rules, the changes feed and
//! long-poll. Written once, against the storage traits.

use std::collections::BTreeMap;
use std::time::Duration;

use klenba_core::metadata::EntryKind;
use klenba_core::types::ChunkRef as CoreChunkRef;
use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::limits::*;
use klenba_protocol::*;

use crate::error::{ApiError, ApiResult};
use crate::notify::Notifier;
use crate::store::{EntryRow, RevisionRow, Store, StoreResult, StoreTx, UserRow};

/// Deeper than any real tree; a guard against looping on a corrupt one.
const MAX_DEPTH: usize = 10_000;

/// 403 unless `namespace` is mounted for `user`.
pub async fn require_mounted<T: StoreTx>(
    tx: &mut T,
    user: &UserRow,
    namespace: NamespaceId,
) -> ApiResult<()> {
    if tx
        .mounts(user.id)
        .await?
        .iter()
        .any(|(ns, _)| *ns == namespace)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "that namespace is not mounted for this user",
        ))
    }
}

/// The entry's current state as clients see it.
pub async fn entry_state<T: StoreTx>(
    tx: &mut T,
    namespace: NamespaceId,
    entry: EntryId,
) -> StoreResult<Option<EntryState>> {
    let Some(row) = tx.entry(namespace, entry).await? else {
        return Ok(None);
    };
    let revision = tx.revision(namespace, entry, row.rev).await?;
    Ok(Some(to_state(&row, revision)))
}

fn to_state(row: &EntryRow, revision: Option<RevisionRow>) -> EntryState {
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

// ---- The changes feed ---------------------------------------------------------------------

pub async fn changes<S: Store>(
    store: &S,
    user: &UserRow,
    namespace: NamespaceId,
    since: u64,
    limit: Option<u32>,
) -> ApiResult<ChangesResponse> {
    let limit = limit.unwrap_or(MAX_CHANGES_PAGE).clamp(1, MAX_CHANGES_PAGE);
    let mut tx = store.begin_read().await?;
    require_mounted(&mut tx, user, namespace).await?;
    // One extra row tells us whether another page is waiting.
    let mut rows = tx.changed_entries(namespace, since, limit + 1).await?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let cursor = rows.last().map_or(since, |r| r.seq);
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
        let revision = tx.revision(namespace, row.entry_id, row.rev).await?;
        entries.push(to_state(row, revision));
    }
    Ok(ChangesResponse {
        entries,
        cursor,
        more,
    })
}

// ---- The revision feed --------------------------------------------------------------------

pub async fn revisions<S: Store>(
    store: &S,
    user: &UserRow,
    namespace: NamespaceId,
    since: u64,
    limit: Option<u32>,
) -> ApiResult<RevisionsResponse> {
    let limit = limit.unwrap_or(MAX_CHANGES_PAGE).clamp(1, MAX_CHANGES_PAGE);
    let mut tx = store.begin_read().await?;
    require_mounted(&mut tx, user, namespace).await?;
    // One extra row tells us whether another page is waiting.
    let mut rows = tx.revisions_since(namespace, since, limit + 1).await?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let cursor = rows.last().map_or(since, |r| r.seq);
    let revisions = rows
        .into_iter()
        .map(|r| RevisionState {
            entry_id: r.entry_id,
            rev: r.rev,
            seq: r.seq,
            parent_id: r.parent_id,
            kind: r.kind,
            name_tag: r.name_tag,
            deleted: r.deleted,
            encrypted_metadata: r.encrypted_metadata,
            chunks: r.chunks.into_iter().map(Into::into).collect(),
            created_at: r.created_at,
            device_id: r.device_id,
        })
        .collect();
    Ok(RevisionsResponse {
        revisions,
        cursor,
        more,
    })
}

// ---- Commit --------------------------------------------------------------------------------

/// Applies `ops` in order in one write transaction; each succeeds or fails on its own.
pub async fn commit<S: Store, N: Notifier>(
    store: &S,
    notifier: &N,
    user: &UserRow,
    device: DeviceId,
    namespace: NamespaceId,
    ops: &[Op],
    now: i64,
) -> ApiResult<Vec<OpResult>> {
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
    let mut tx = store.begin_write(Some(namespace)).await?;
    require_mounted(&mut tx, user, namespace).await?;
    let mut results = Vec::with_capacity(ops.len());
    for op in ops {
        results.push(apply(&mut tx, namespace, device, op, now).await?);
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
        notifier.publish(namespace, seq);
    }
    Ok(results)
}

/// Why an operation cannot be applied, found before anything is written.
struct Refused(ConflictCode);

type Check<T> = Result<T, Refused>;

async fn apply<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
    device: DeviceId,
    op: &Op,
    now: i64,
) -> StoreResult<OpResult> {
    let entry_id = op.entry_id();
    match check_and_write(tx, ns, device, op, now).await? {
        Ok(result) => Ok(result),
        Err(Refused(code)) => Ok(OpResult::Conflict {
            code,
            current: entry_state(tx, ns, entry_id).await?,
        }),
    }
}

async fn check_and_write<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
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
            if tx.entry(ns, *entry_id).await?.is_some() {
                return Ok(Err(Refused(ConflictCode::Exists)));
            }
            check!(parent_is_live_folder(tx, ns, *parent_id).await?);
            check!(name_free(tx, ns, *parent_id, *name_tag, None).await?);
            let chunks = check!(chunks_valid(tx, ns, *kind, chunks).await?);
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
            let current = check!(current_live(tx, ns, *entry_id, *base_rev).await?);
            check!(same_kind(&current, *kind));
            let chunks = check!(chunks_valid(tx, ns, current.kind, chunks).await?);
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
            let current = check!(current_live(tx, ns, *entry_id, *base_rev).await?);
            check!(same_kind(&current, *kind));
            check!(parent_is_live_folder(tx, ns, *parent_id).await?);
            check!(no_cycle(tx, ns, *entry_id, *parent_id).await?);
            check!(name_free(tx, ns, *parent_id, *name_tag, Some(*entry_id)).await?);
            // Moving does not change content: the chunks carry over.
            let chunks = tx
                .revision(ns, *entry_id, current.rev)
                .await?
                .map(|r| r.chunks)
                .unwrap_or_default();
            let row = EntryRow {
                parent_id: *parent_id,
                name_tag: *name_tag,
                rev: current.rev + 1,
                ..current
            };
            (row, encrypted_metadata.clone(), chunks)
        }
        Op::Delete { entry_id, base_rev } => {
            let current = check!(current_live(tx, ns, *entry_id, *base_rev).await?);
            if current.kind == EntryKind::Dir && tx.live_child_exists(ns, *entry_id).await? {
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

    let seq = tx.next_seq(ns).await?;
    let row = EntryRow { seq, ..row };
    tx.put_entry(ns, &row).await?;
    tx.insert_revision(
        ns,
        &RevisionRow {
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
        },
    )
    .await?;
    Ok(Ok(OpResult::Ok { rev: row.rev, seq }))
}

/// The entry, if it exists, is live, and is at `base_rev`.
async fn current_live<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
    entry: EntryId,
    base_rev: u64,
) -> StoreResult<Check<EntryRow>> {
    Ok(match tx.entry(ns, entry).await? {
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

async fn parent_is_live_folder<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
    parent: EntryId,
) -> StoreResult<Check<()>> {
    if parent == EntryId::ROOT {
        return Ok(Ok(()));
    }
    Ok(match tx.entry(ns, parent).await? {
        None => Err(Refused(ConflictCode::ParentMissing)),
        Some(p) if p.deleted => Err(Refused(ConflictCode::ParentMissing)),
        Some(p) if p.kind != EntryKind::Dir => Err(Refused(ConflictCode::ParentNotFolder)),
        Some(_) => Ok(()),
    })
}

async fn name_free<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
    parent: EntryId,
    name_tag: klenba_core::NameTag,
    except: Option<EntryId>,
) -> StoreResult<Check<()>> {
    Ok(if tx.name_tag_taken(ns, parent, name_tag, except).await? {
        Err(Refused(ConflictCode::NameTaken))
    } else {
        Ok(())
    })
}

/// Moving `entry` under `new_parent` must not put it inside itself.
async fn no_cycle<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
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
        match tx.entry(ns, current).await? {
            Some(e) => current = e.parent_id,
            None => return Ok(Ok(())),
        }
    }
    Ok(Err(Refused(ConflictCode::Cycle)))
}

async fn chunks_valid<T: StoreTx>(
    tx: &mut T,
    ns: NamespaceId,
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
    let stored = tx.chunk_sizes(ns, &ids).await?;
    let all_present = chunks
        .iter()
        .all(|c| stored.get(&c.id) == Some(&u64::from(c.len)));
    Ok(if all_present {
        Ok(chunks.iter().copied().map(Into::into).collect())
    } else {
        Err(Refused(ConflictCode::MissingChunks))
    })
}

// ---- Long-poll ---------------------------------------------------------------------------

/// Returns the namespaces past their cursor: at once if any already are, otherwise as
/// soon as a commit advances one, or none when the timeout passes.
pub async fn wait<S: Store, N: Notifier>(
    store: &S,
    notifier: &N,
    user: &UserRow,
    cursors: &BTreeMap<NamespaceId, u64>,
    timeout_s: Option<u64>,
) -> ApiResult<Vec<NamespaceId>> {
    if cursors.is_empty() {
        return Err(ApiError::malformed("give at least one namespace cursor"));
    }
    let timeout = Duration::from_secs(timeout_s.unwrap_or(WAIT_DEFAULT_SECS).min(WAIT_MAX_SECS));
    // Subscribe before reading, so a commit in between is not missed.
    let receivers: Vec<_> = cursors
        .keys()
        .map(|ns| (*ns, notifier.subscribe(*ns)))
        .collect();
    let mut tx = store.begin_read().await?;
    let mut changed = Vec::new();
    for (ns, cursor) in cursors {
        require_mounted(&mut tx, user, *ns).await?;
        if tx.seq(*ns).await?.unwrap_or(0) > *cursor {
            changed.push(*ns);
        }
    }
    drop(tx);
    if !changed.is_empty() {
        return Ok(changed);
    }

    let (sender, mut first) = tokio::sync::mpsc::channel(receivers.len());
    let mut watchers = tokio::task::JoinSet::new();
    for (ns, mut rx) in receivers {
        let cursor = cursors[&ns];
        let sender = sender.clone();
        watchers.spawn(async move {
            if rx.wait_for(|seq| *seq > cursor).await.is_ok() {
                let _ = sender.send(ns).await;
            }
        });
    }
    drop(sender);
    let mut changed = Vec::new();
    if let Ok(Some(ns)) = tokio::time::timeout(timeout, first.recv()).await {
        changed.push(ns);
        // Others that changed at the same moment.
        while let Ok(ns) = first.try_recv() {
            changed.push(ns);
        }
    }
    watchers.abort_all();
    changed.sort();
    Ok(changed)
}
