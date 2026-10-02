//! Moving a home server's data in, from `klenba-server admin export` (design D3), and
//! restoring a backup, which holds the same export. Each object is imported into only
//! when it is empty, skipped when it already holds exactly the file's rows, and refused
//! otherwise, so an import that stopped halfway can simply be run again. Each runs as
//! one call, so it is whole or absent. A dry run says which it would be, writing
//! nothing, so a restore can ask every object before it writes to any.
//!
//! The rows go in through the Worker's own stores, and the report reads them back.

use klenba_core::NamespaceId;
use klenba_protocol::export::{
    AccountsExport, AccountsImport, Imported, NamespaceExport, NamespaceReport,
};
use klenba_rules::blob::BlobName;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::store::{
    AccountStore, AccountTx, DeviceRow, EntryRow, InviteRow, NamespaceStore, NamespaceTx,
    RevisionRow, UserRow,
};

use crate::account_store::DoAccountStore;
use crate::storage::DoStore;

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
        })
        .await?;
    }
    tx.commit().await?;
    store.set_secret(&import.secret)?;
    Ok(Imported::Imported)
}

/// What importing `export` over `current` would do.
fn namespace_decision(current: &NamespaceExport, export: &NamespaceExport) -> ApiResult<Imported> {
    if current == export {
        return Ok(Imported::AlreadyThere);
    }
    let empty = current.seq == 0
        && current.entries.is_empty()
        && current.revisions.is_empty()
        && current.chunks.is_empty();
    if !empty {
        return Err(ApiError::malformed(format!(
            "namespace {} already holds other data: import only into an empty one",
            export.id
        )));
    }
    Ok(Imported::Imported)
}

/// Writes one namespace's rows into its object, or with `dry_run` says whether it would.
pub async fn import_namespace(
    store: DoStore,
    export: NamespaceExport,
    dry_run: bool,
) -> ApiResult<Imported> {
    if dry_run {
        let current = store
            .read_namespace(export.id)
            .await?
            .export_rows(export.id)?;
        return namespace_decision(&current, &export);
    }
    let mut tx = store.write_namespace(export.id).await?;
    let current = tx.export_rows(export.id)?;
    if namespace_decision(&current, &export)? == Imported::AlreadyThere {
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

/// Everything one namespace's object holds, in one read transaction: a backup's share.
pub async fn namespace_export(store: DoStore, id: NamespaceId) -> ApiResult<NamespaceExport> {
    Ok(store.read_namespace(id).await?.export_rows(id)?)
}

/// What one namespace's object holds, to compare with the file.
pub async fn namespace_report(store: DoStore, id: NamespaceId) -> ApiResult<NamespaceReport> {
    let rows = namespace_export(store, id).await?;
    Ok(NamespaceReport {
        id,
        seq: rows.seq,
        usage_bytes: rows.usage_bytes,
        entries: rows.entries.len() as u64,
        revisions: rows.revisions.len() as u64,
        chunks: rows.chunks.len() as u64,
    })
}
