//! Moving a home server's data in, from `klenba-server admin export` (design D3), and
//! restoring a backup of version 2, which holds the same export. Each object is imported
//! into only when it is empty, skipped when it already holds exactly the file's rows, and
//! refused otherwise, so an import that stopped halfway can simply be run again. Each
//! runs as one call, so it is whole or absent. A dry run says which it would be, writing
//! nothing, so a restore can ask every object before it writes to any. The rows go in
//! through the Worker's own stores, and the report counts them.
//!
//! A streamed backup (version 3) is copied out and written back page by page instead,
//! in many short calls (`stream-the-worker-backups`, design D1, D2 and D6): see
//! "Streamed backups" below.

use klenba_core::NamespaceId;
use klenba_protocol::export::{
    AccountsExport, AccountsImport, BackupPage, Imported, NamespaceExport, NamespaceReport,
};
use klenba_rules::blob::BlobName;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::store::{
    AccountStore, AccountTx, DeviceRow, EntryRow, InviteRow, NamespaceStore, NamespaceTx,
    RevisionRow, UserRow,
};

use crate::account_store::DoAccountStore;
use crate::storage::{DoStore, PageLimits};

fn no_accounts(accounts: &AccountsExport) -> bool {
    accounts.users.is_empty()
        && accounts.invites.is_empty()
        && accounts.devices.is_empty()
        && accounts.owners.is_empty()
        && accounts.mounts.is_empty()
}

/// Writes the accounts, and the server secret, into the Accounts object, or with
/// `dry_run` says whether it would.
pub async fn import_accounts(
    store: DoAccountStore,
    import: AccountsImport,
    dry_run: bool,
) -> ApiResult<Imported> {
    let current = store.export_rows()?;
    if current == import.accounts && store.secret()? == import.secret {
        return Ok(Imported::AlreadyThere);
    }
    if !no_accounts(&current) {
        return Err(ApiError::malformed(
            "the Worker already holds other accounts: import only into an empty one",
        ));
    }
    if dry_run {
        return Ok(Imported::Imported);
    }
    let accounts = import.accounts;
    let mut tx = store.write_accounts().await?;
    for u in accounts.users {
        tx.insert_user(&UserRow {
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
        .await?;
    }
    for o in accounts.owners {
        tx.insert_namespace(o.namespace, o.owner).await?;
    }
    for d in accounts.devices {
        tx.insert_device(&DeviceRow {
            id: d.id,
            user_id: d.user_id,
            name: d.name,
            token_hash: d.token_hash,
            created_at: d.created_at,
            last_seen_at: d.last_seen_at,
        })
        .await?;
    }
    for m in accounts.mounts {
        tx.insert_mount(m.user, m.namespace, &m.path).await?;
    }
    for i in accounts.invites {
        tx.insert_invite(&InviteRow {
            code_hash: i.code_hash,
            username: i.username,
            user_id: i.user_id,
            namespace_id: i.namespace_id,
            created_at: i.created_at,
            expires_at: i.expires_at,
            used_at: i.used_at,
            quota_bytes: i.quota_bytes,
        })
        .await?;
    }
    tx.commit().await?;
    store.set_secret(&import.secret)?;
    Ok(Imported::Imported)
}

/// What importing `export` into a namespace that holds `held` would do, by its counts:
/// import into an empty one, refuse one whose counts differ from the file's, and
/// otherwise read its rows to compare, which then are no more than the file's.
fn namespace_decision(
    tx: &mut crate::storage::DoTx,
    export: &NamespaceExport,
) -> ApiResult<Imported> {
    let held = tx.report(export.id)?;
    let empty = held.seq == 0 && held.entries == 0 && held.revisions == 0 && held.chunks == 0;
    if empty {
        return Ok(Imported::Imported);
    }
    let counts = |r: &NamespaceReport| (r.seq, r.usage_bytes, r.entries, r.revisions, r.chunks);
    let file = NamespaceReport {
        id: export.id,
        seq: export.seq,
        usage_bytes: export.usage_bytes,
        entries: export.entries.len() as u64,
        revisions: export.revisions.len() as u64,
        chunks: export.chunks.len() as u64,
    };
    if counts(&held) == counts(&file) && tx.export_rows(export.id)? == *export {
        return Ok(Imported::AlreadyThere);
    }
    Err(ApiError::malformed(format!(
        "namespace {} already holds other data: import only into an empty one",
        export.id
    )))
}

/// Writes one namespace's rows into its object, or with `dry_run` says whether it would.
pub async fn import_namespace(
    store: DoStore,
    export: NamespaceExport,
    dry_run: bool,
) -> ApiResult<Imported> {
    if dry_run {
        let mut tx = store.read_namespace(export.id).await?;
        return namespace_decision(&mut tx, &export);
    }
    let mut tx = store.write_namespace(export.id).await?;
    if namespace_decision(&mut tx, &export)? == Imported::AlreadyThere {
        return Ok(Imported::AlreadyThere);
    }
    for c in &export.chunks {
        let name = BlobName::from_db(c.blob_name.clone());
        tx.insert_chunk(c.id, c.size, c.created_at, &name).await?;
    }
    for r in export.revisions {
        tx.insert_revision(&RevisionRow {
            entry_id: r.entry_id,
            rev: r.rev,
            seq: r.seq,
            parent_id: r.parent_id,
            kind: r.kind,
            name_tag: r.name_tag,
            deleted: r.deleted,
            encrypted_metadata: r.encrypted_metadata,
            device_id: r.device_id,
            created_at: r.created_at,
            chunks: r.chunks.into_iter().map(Into::into).collect(),
        })
        .await?;
    }
    for e in export.entries {
        tx.put_entry(&EntryRow {
            entry_id: e.entry_id,
            parent_id: e.parent_id,
            kind: e.kind,
            name_tag: e.name_tag,
            rev: e.rev,
            deleted: e.deleted,
            seq: e.seq,
        })
        .await?;
    }
    // As the home server had them, whatever inserting the revisions marked.
    for c in &export.chunks {
        tx.set_referenced(c.id, c.referenced)?;
    }
    tx.set_state(export.seq, export.usage_bytes)?;
    tx.commit().await?;
    Ok(Imported::Imported)
}

/// Everything one namespace's object holds, in one read transaction.
pub async fn namespace_export(store: DoStore, id: NamespaceId) -> ApiResult<NamespaceExport> {
    Ok(store.read_namespace(id).await?.export_rows(id)?)
}

/// What one namespace's object holds, counted, to compare with a file or a backup.
pub async fn namespace_report(store: DoStore, id: NamespaceId) -> ApiResult<NamespaceReport> {
    Ok(store.read_namespace(id).await?.report(id)?)
}

// ---- Streamed backups (design D1, D2, D6) -----------------------------------------------

/// What a backup of the namespace begun now holds: the start of its copy.
pub async fn backup_start(store: DoStore, id: NamespaceId) -> ApiResult<NamespaceReport> {
    Ok(store.read_namespace(id).await?.backup_report(id)?)
}

/// The backup's page after `after`, up to `upto`, and the sequence value it ends at.
pub async fn backup_page(
    store: DoStore,
    id: NamespaceId,
    after: u64,
    upto: u64,
    limits: PageLimits,
) -> ApiResult<(BackupPage, u64)> {
    Ok(store
        .read_namespace(id)
        .await?
        .backup_page(after, upto, limits)?)
}

fn holds_other_data(id: NamespaceId) -> ApiError {
    ApiError::malformed(format!(
        "namespace {id} already holds other data: restore only into an empty one"
    ))
}

/// What restoring a backup that holds `backup` of this namespace would do: restore it,
/// when the namespace is empty or a restore of it stopped before finishing, since no
/// commit leaves the sequence value at 0; nothing, when it already holds every revision
/// the backup does and no other; and otherwise refuse.
fn restore_decision(held: &NamespaceReport, backup: &NamespaceReport) -> ApiResult<Imported> {
    if held.seq == 0 {
        Ok(Imported::Imported)
    } else if (held.seq, held.entries, held.revisions)
        == (backup.seq, backup.entries, backup.revisions)
    {
        Ok(Imported::AlreadyThere)
    } else {
        Err(holds_other_data(held.id))
    }
}

/// What restoring a backup that holds `backup` of this namespace would do, writing
/// nothing.
pub async fn restore_status(store: DoStore, backup: NamespaceReport) -> ApiResult<Imported> {
    let held = store.read_namespace(backup.id).await?.report(backup.id)?;
    restore_decision(&held, &backup)
}

/// Writes one page of a backup into the namespace, which must not have finished a
/// restore or been committed to.
pub async fn restore_page(store: DoStore, id: NamespaceId, page: BackupPage) -> ApiResult<()> {
    let mut tx = store.write_namespace(id).await?;
    if tx.seq().await? != 0 {
        return Err(holds_other_data(id));
    }
    tx.restore_rows(&page)?;
    tx.commit().await?;
    Ok(())
}

/// Finishes a restore once every page is written: the namespace takes the backup's
/// sequence value, and its usage is its chunks'. Refused, finishing nothing, unless it
/// holds exactly the entries, revisions and chunks the backup does.
pub async fn restore_finish(store: DoStore, backup: NamespaceReport) -> ApiResult<()> {
    let id = backup.id;
    let mut tx = store.write_namespace(id).await?;
    let held = tx.report(id)?;
    if restore_decision(&held, &backup)? == Imported::AlreadyThere {
        return Ok(());
    }
    let chunks = tx.referenced_chunks()?;
    if (held.entries, held.revisions, chunks) != (backup.entries, backup.revisions, backup.chunks) {
        return Err(ApiError::malformed(format!(
            "namespace {id} does not hold what the backup does: {} entries, {} revisions \
             and {chunks} chunks, where the backup has {}, {} and {}. Run the restore \
             again; if it says so again, the backup is incomplete or the server held other \
             data",
            held.entries, held.revisions, backup.entries, backup.revisions, backup.chunks
        )));
    }
    let usage = tx.chunk_usage()?;
    tx.set_state(backup.seq, usage)?;
    tx.commit().await?;
    Ok(())
}
