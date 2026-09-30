//! Fetching the revision feed into this computer's copy of the history.

use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::{EntryId, NamespaceId, naming};
use klenba_protocol::{RevisionState, RevisionsResponse};

use super::model::{Body, Revision};
use crate::api::{ApiError, Client};
use crate::error::{Error, ErrorKind, Result};
use crate::sync::model::Content;
use crate::sync::state::State;

/// Said when the server has no revision feed.
pub const SERVER_TOO_OLD: &str =
    "the server needs updating before klenba can show history or restore files";

/// One page of the revision feed. A server without the feed answers 404.
pub async fn page(
    client: &Client,
    namespace: NamespaceId,
    since: u64,
) -> Result<RevisionsResponse> {
    client
        .revisions(namespace, since, None)
        .await
        .map_err(|e| match e {
            ApiError::Status { status: 404, .. } => Error::new(ErrorKind::Server, SERVER_TOO_OLD),
            e => e.into(),
        })
}

/// Turns one revision from the feed into history. Metadata that does not decrypt for
/// this entry and revision, whose kind disagrees with the server's, or whose name could
/// not exist on every platform is unreadable, as in a sync.
pub fn to_revision(keys: &NamespaceKeys, r: RevisionState) -> Revision {
    let body = if r.deleted {
        Body::Deleted
    } else {
        let readable = EntryMetadata::decrypt(keys, r.entry_id, r.rev, &r.encrypted_metadata)
            .ok()
            .filter(|meta| meta.kind == r.kind && naming::validate(&meta.name).is_ok())
            .filter(|_| r.parent_id != r.entry_id && r.entry_id != EntryId::ROOT);
        match readable {
            Some(meta) => Body::Live {
                name: meta.name,
                mtime_ns: meta.mtime_ns,
                content: match meta.kind {
                    EntryKind::Dir => None,
                    EntryKind::File => Some(Content {
                        size: meta.size,
                        exec: meta.executable,
                        chunks: r.chunks.into_iter().map(Into::into).collect(),
                    }),
                },
            },
            None => Body::Unreadable,
        }
    };
    Revision {
        seq: r.seq,
        id: r.entry_id,
        rev: r.rev,
        parent: r.parent_id,
        kind: r.kind,
        saved_at: r.created_at,
        device: r.device_id,
        body,
    }
}

/// Brings the copy of the history up to date: every revision past the stored cursor, one
/// page per transaction.
pub async fn fetch(
    client: &Client,
    namespace: NamespaceId,
    keys: &NamespaceKeys,
    state: &State,
) -> Result<()> {
    let mut cursor = state.history_cursor().await?;
    loop {
        let page = page(client, namespace, cursor).await?;
        let revisions: Vec<Revision> = page
            .revisions
            .into_iter()
            .map(|r| to_revision(keys, r))
            .collect();
        state.add_history(&revisions, page.cursor).await?;
        cursor = page.cursor;
        if !page.more {
            return Ok(());
        }
    }
}
