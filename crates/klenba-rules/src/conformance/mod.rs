//! The conformance suites: behaviour every storage backend must show, written once
//! against the storage traits.
//!
//! [`accounts`] runs against an [`AccountStore`]; [`namespace`] against a
//! [`NamespaceStore`] that can make a namespace to work in ([`FreshNamespace`]). Each case
//! is a public, generic `async fn case<S: ...>(store: S)`. A backend's tests run them all
//! with [`accounts_conformance!`](crate::accounts_conformance) and
//! [`namespace_conformance!`](crate::namespace_conformance), and the backend is done when
//! both suites pass. The cases that race threads need tokio's runtime, natively; the rest
//! also run inside a Worker, which `klenba-worker`'s tests do.

pub(crate) use std::collections::HashMap;
pub(crate) use std::future::Future;

pub(crate) use klenba_core::metadata::EntryKind;
pub(crate) use klenba_core::types::ChunkRef;
pub(crate) use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
pub(crate) use klenba_protocol::DeviceId;

pub(crate) use crate::blob::BlobName;
pub use crate::memory::{MemoryBlobs, now};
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

/// Runs the accounts suite against a backend. `$make` is an async expression giving the
/// backend and a guard to keep alive while the case runs, such as a temporary directory.
#[macro_export]
macro_rules! accounts_conformance {
    ($make:expr) => {
        $crate::__conformance_cases!(accounts, $make;
            reachable,
            invites_and_users,
            an_invite_gives_its_user_the_quota,
            devices,
            namespaces_and_mounts,
            writes_are_serialized,
            uncommitted_writes_roll_back,
            owners_and_their_quota,
            a_signed_in_device_brings_its_mounts,
            a_failed_signup_leaves_nothing,
            failed_sign_ins_are_kept_per_key,
            ten_failed_sign_ins_throttle_until_the_window_passes,
            a_username_no_account_could_have_is_never_stored,
            prelogin_looks_the_same_for_real_and_unknown_users,
            signup_checks_the_bundle_against_the_invite,
            password_and_recovery_key_changes,
            recovery_bundle_and_recover,
            revoked_devices_and_disabled_users,
            deleting_a_user_removes_what_is_theirs,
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
            batched_reads,
            namespaces_are_separate,
            writes_are_serialized,
            reads_see_one_snapshot,
            uncommitted_writes_roll_back,
            operations_and_revisions,
            revision_conflicts,
            tree_rules,
            the_root_cannot_be_created,
            commit_limits,
            a_move_without_its_revision_is_an_error,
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
            purging_empties_a_namespace,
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
