//! Pulling the server's changes into the remote tree.

use klenba_core::keys::NamespaceKeys;
use klenba_core::metadata::{EntryKind, EntryMetadata};
use klenba_core::naming;
use klenba_core::{EntryId, NamespaceId};
use klenba_protocol::EntryState;

use super::model::{Content, Node, RemoteNode};
use super::scan::WORK_DIR;
use super::state::{RemoteRow, State};
use crate::api::Client;
use crate::error::Result;

/// Turns one entry from the changes feed into a remote row. An entry whose metadata does
/// not decrypt, whose kinds disagree, or whose name could not exist on every platform is
/// unreadable: it may have been tampered with, and is never applied. So is one at the
/// root named as the folder's own work directory, in any case or Unicode form: what it
/// holds would land among downloads in progress, where no scan sees it.
pub fn to_row(namespace: NamespaceId, keys: &NamespaceKeys, state: EntryState) -> RemoteRow {
    let (id, rev) = (state.entry_id, state.rev);
    if state.deleted {
        return RemoteRow::Deleted { id, rev };
    }
    let entry = state.into_entry(namespace);
    let readable = EntryMetadata::decrypt_for_entry(keys, &entry)
        .ok()
        .filter(|meta| naming::validate(&meta.name).is_ok())
        .filter(|meta| !(entry.parent_id == EntryId::ROOT && is_work_dir(&meta.name)))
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

/// Whether `name` is the work directory's, as a computer that ignores case or Unicode
/// form would take it.
pub fn is_work_dir(name: &str) -> bool {
    naming::normalize(name) == WORK_DIR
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

#[cfg(test)]
mod tests {
    use klenba_core::keys::{Argon2Params, create_account};
    use klenba_core::{NameTag, UserId};

    use super::*;

    fn keys(namespace: NamespaceId) -> NamespaceKeys {
        let account =
            create_account(UserId::random(), namespace, "pw", Argon2Params::MINIMUM).unwrap();
        let bundle = account.bundle;
        let master = bundle
            .unlock_with_password(&bundle.password_keys("pw").unwrap())
            .unwrap();
        bundle.namespace_key(&master, namespace).unwrap().subkeys()
    }

    /// An entry named `name` in `parent`, its metadata encrypted as a client would.
    fn entry(keys: &NamespaceKeys, parent: EntryId, name: &str) -> EntryState {
        let id = EntryId::random();
        EntryState {
            entry_id: id,
            parent_id: parent,
            kind: EntryKind::Dir,
            name_tag: NameTag::from_bytes([0; 32]),
            rev: 1,
            deleted: false,
            encrypted_metadata: EntryMetadata::dir(name, 0).encrypt(keys, id, 1).unwrap(),
            chunks: vec![],
        }
    }

    #[test]
    fn names_that_would_escape_or_hide_are_unreadable() {
        let ns = NamespaceId::random();
        let keys = keys(ns);
        let read = |parent, name: &str| to_row(ns, &keys, entry(&keys, parent, name));
        let folder = EntryId::random();
        for name in [
            "..",
            ".",
            "a/b",
            "",
            ".klenba",
            ".KLENBA",
            ".Klenba",
            ".\u{212A}lenba",
        ] {
            assert!(
                matches!(read(EntryId::ROOT, name), RemoteRow::Unreadable { .. }),
                "{name:?} at the root"
            );
        }
        for name in ["..", "a/b"] {
            assert!(
                matches!(read(folder, name), RemoteRow::Unreadable { .. }),
                "{name:?} in a folder"
            );
        }
        // Only the root's: inside a folder, the name is an ordinary one.
        assert!(matches!(read(folder, ".klenba"), RemoteRow::Live(_)));
        assert!(matches!(
            read(EntryId::ROOT, ".klenba2"),
            RemoteRow::Live(_)
        ));
    }
}
