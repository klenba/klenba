//! Pulling the server's changes into the remote tree.

use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming;
use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::EntryState;

use super::model::{Content, Node, RemoteNode};
use super::state::{RemoteRow, State};
use crate::api::Client;
use crate::error::Result;

/// Turns one entry from the changes feed into a remote row. An entry whose metadata does
/// not decrypt, whose kinds disagree, or whose name could not exist on every platform is
/// unreadable: it may have been tampered with, and is never applied.
pub fn to_row(namespace: NamespaceId, keys: &NamespaceKeys, state: EntryState) -> RemoteRow {
    let (id, rev) = (state.entry_id, state.rev);
    if state.deleted {
        return RemoteRow::Deleted { id, rev };
    }
    let entry = state.into_entry(namespace);
    let readable = EntryMetadata::decrypt_for_entry(keys, &entry)
        .ok()
        .filter(|meta| naming::validate(&meta.name).is_ok())
        .filter(|_| entry.parent_id != id && id != EntryId::ROOT);
    let Some(meta) = readable else {
        return RemoteRow::Unreadable { id, rev };
    };
    let content = match meta.kind {
        EntryKind::Dir => None,
        EntryKind::File => Some(Content {
            size: meta.size,
            exec: meta.executable,
            chunks: entry.current.chunks,
        }),
    };
    RemoteRow::Live(RemoteNode {
        node: Node {
            id,
            parent: entry.parent_id,
            name: meta.name,
            kind: meta.kind,
            mtime_ns: meta.mtime_ns,
            content,
        },
        rev,
    })
}

/// Pulls every change since the stored cursor, one page per transaction. Returns the
/// entries that could not be read.
pub async fn pull(
    client: &Client,
    namespace: NamespaceId,
    keys: &NamespaceKeys,
    state: &State,
) -> Result<Vec<EntryId>> {
    let mut cursor = state.cursor().await?;
    let mut unreadable = Vec::new();
    loop {
        let page = client.changes(namespace, cursor, None).await?;
        let rows: Vec<RemoteRow> = page
            .entries
            .into_iter()
            .map(|e| to_row(namespace, keys, e))
            .collect();
        unreadable.extend(rows.iter().filter_map(|r| match r {
            RemoteRow::Unreadable { id, .. } => Some(*id),
            _ => None,
        }));
        state.apply_page(&rows, page.cursor).await?;
        cursor = page.cursor;
        if !page.more {
            return Ok(unreadable);
        }
    }
}
