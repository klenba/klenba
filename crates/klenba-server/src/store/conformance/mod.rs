//! The conformance suites: behaviour every storage backend must show, written once
//! against the storage traits.
//!
//! [`accounts`] runs against an [`AccountStore`]; [`namespace`] against a
//! [`NamespaceStore`] that can make a namespace to work in ([`FreshNamespace`]). Each case
//! is a generic `async fn case<S: ...>(store: S)`, and the `conformance!` list at the
//! bottom of each suite runs every case against every backend. A new backend adds itself
//! to the macro here and is done when both suites pass.

use super::*;

/// Runs each case against every backend.
macro_rules! conformance {
    ($($case:ident),* $(,)?) => {
        mod sqlite {
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn $case() {
                    let (store, _dir) = crate::store::sqlite::tests::temp_store().await;
                    super::$case(store).await;
                }
            )*
        }
    };
}

mod accounts;
mod namespace;

/// A user with a root namespace mounted at `/`, as signup creates.
pub(crate) async fn user_with_namespace<S: AccountStore>(
    store: &S,
    n: u8,
) -> (UserId, NamespaceId) {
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
pub(crate) trait FreshNamespace: NamespaceStore {
    /// A namespace nothing has been written to, a different one for each `n`.
    fn fresh_namespace(&self, n: u8) -> impl Future<Output = NamespaceId> + Send;
}

impl FreshNamespace for SqliteStore {
    /// At home the accounts side records a namespace before anything is written to it,
    /// as signup does.
    async fn fresh_namespace(&self, n: u8) -> NamespaceId {
        user_with_namespace(self, n).await.1
    }
}
