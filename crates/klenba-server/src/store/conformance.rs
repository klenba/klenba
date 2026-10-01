//! Both conformance suites from `klenba_rules`, run against SQLite.

use klenba_core::NamespaceId;
use klenba_rules::conformance::{FreshNamespace, user_with_namespace};

use super::SqliteStore;

impl FreshNamespace for SqliteStore {
    /// At home the accounts side records a namespace before anything is written to it,
    /// as signup does.
    async fn fresh_namespace(&self, n: u8) -> NamespaceId {
        user_with_namespace(self, n).await.1
    }
}

klenba_rules::accounts_conformance!(crate::store::sqlite::tests::temp_store());
klenba_rules::namespace_conformance!(crate::store::sqlite::tests::temp_store());
