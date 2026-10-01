//! The conformance suites: behaviour every storage backend must show, written once
//! against the storage traits.
//!
//! [`accounts`] runs against an [`AccountStore`]; [`namespace`] against a
//! [`NamespaceStore`] that can make a namespace to work in ([`FreshNamespace`]). Each case
//! is a public, generic `async fn case<S: ...>(store: S)`. A backend's tests run them all
//! with [`accounts_conformance!`](crate::accounts_conformance) and
//! [`namespace_conformance!`](crate::namespace_conformance), and the backend is done when
//! both suites pass. Native only: the cases use tokio's runtime.

pub(crate) use std::collections::HashMap;
pub(crate) use std::future::Future;

pub(crate) use klenba_core::metadata::EntryKind;
pub(crate) use klenba_core::types::ChunkRef;
pub(crate) use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
pub(crate) use klenba_protocol::DeviceId;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) use crate::blob::BlobName;
use crate::blob::{BlobStore, StoredBlob};
pub(crate) use crate::store::*;

pub mod accounts;
pub mod namespace;

/// A user with a root namespace mounted at `/`, as signup creates.
pub async fn user_with_namespace<S: AccountStore>(store: &S, n: u8) -> (UserId, NamespaceId) {
    let user = UserRow {
        id: UserId::from_bytes([n; 16]),
        username: format!("user{n}"),
        disabled: false,
        quota_bytes: None,
        created_at: 0,
        password_verifier: [0; 32],
        recovery_verifier: [0; 32],
        bundle: Vec::new(),
        bundle_rev: 1,
    };
    let ns = NamespaceId::from_bytes([n.wrapping_add(100); 16]);
    let mut tx = store.write_accounts().await.unwrap();
    tx.insert_user(&user).await.unwrap();
    tx.insert_namespace(ns, user.id).await.unwrap();
    tx.insert_mount(user.id, ns, "/").await.unwrap();
    tx.commit().await.unwrap();
    (user.id, ns)
}

/// How the namespace suite gets a namespace to work in.
pub trait FreshNamespace: NamespaceStore {
    /// A namespace nothing has been written to, a different one for each `n`.
    fn fresh_namespace(&self, n: u8) -> impl Future<Output = NamespaceId> + Send;
}

/// Chunk bytes in memory: the blob store contract with neither a disk nor a bucket, for
/// the namespace suite.
#[derive(Clone, Default)]
pub struct MemoryBlobs {
    stored: Arc<Mutex<Blobs>>,
}

/// Each blob, by its namespace, chunk and name: its bytes, and when they were stored.
type Blobs = HashMap<(NamespaceId, ChunkId, BlobName), (Vec<u8>, i64)>;

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

impl BlobStore for MemoryBlobs {
    async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: Vec<u8>,
    ) -> io::Result<BlobName> {
        let name = BlobName::random();
        self.stored
            .lock()
            .expect("not poisoned")
            .insert((namespace, id, name.clone()), (bytes, unix_now()));
        Ok(name)
    }

    async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> io::Result<Option<Vec<u8>>> {
        let stored = self.stored.lock().expect("not poisoned");
        Ok(stored
            .get(&(namespace, id, name.clone()))
            .map(|(bytes, _)| bytes.clone()))
    }

    async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> io::Result<()> {
        self.stored
            .lock()
            .expect("not poisoned")
            .remove(&(namespace, id, name.clone()));
        Ok(())
    }

    async fn list(&self, namespace: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        let stored = self.stored.lock().expect("not poisoned");
        Ok(stored
            .iter()
            .filter(|((ns, _, _), _)| *ns == namespace)
            .map(|((ns, id, name), (_, at))| StoredBlob {
                namespace: *ns,
                id: *id,
                name: name.clone(),
                stored_at: *at,
            })
            .collect())
    }

    async fn remove_interrupted(&self, _before: i64) -> io::Result<usize> {
        Ok(0) // A write here is whole or absent.
    }
}

/// Runs the accounts suite against a backend. `$make` is an async expression giving the
/// backend and a guard to keep alive while the case runs, such as a temporary directory.
#[macro_export]
macro_rules! accounts_conformance {
    ($make:expr) => {
        $crate::__conformance_cases!(accounts, $make;
            reachable,
            invites_and_users,
            devices,
            namespaces_and_mounts,
            writes_are_serialized,
            uncommitted_writes_roll_back,
            owners_and_their_quota,
            a_signed_in_device_brings_its_mounts,
            a_failed_signup_leaves_nothing,
        );
    };
}

/// Runs the namespace suite against a backend whose store is a
/// [`FreshNamespace`](crate::conformance::FreshNamespace). `$make` is as for
/// [`accounts_conformance!`](crate::accounts_conformance).
#[macro_export]
macro_rules! namespace_conformance {
    ($make:expr) => {
        $crate::__conformance_cases!(namespace, $make;
            an_empty_namespace_reads_empty,
            entries_revisions_and_chunks,
            namespaces_are_separate,
            writes_are_serialized,
            reads_see_one_snapshot,
            uncommitted_writes_roll_back,
            operations_and_revisions,
            revision_conflicts,
            tree_rules,
            chunk_references,
            one_conflict_does_not_sink_the_batch,
            edit_beats_delete,
            racing_commits,
            changes_feed,
            revision_feed,
            recording_chunks,
            cleanup_of_uncommitted_chunks,
            cleanup_racing_a_commit,
            sweeping_leftovers,
        );
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __conformance_cases {
    ($suite:ident, $make:expr; $($case:ident),* $(,)?) => {
        mod $suite {
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn $case() {
                    let (backend, _guard) = $make.await;
                    $crate::conformance::$suite::$case(backend).await;
                }
            )*
        }
    };
}
