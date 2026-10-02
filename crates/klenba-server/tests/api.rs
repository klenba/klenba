//! The shared API suite (`klenba-api-conformance`) against the home server.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;

use klenba_api_conformance::Backend;
use klenba_core::{NamespaceId, UserId};
use klenba_server::store::{AccountStore, AccountTx};
use klenba_server::testing::TestServer;

struct Home(TestServer);

impl Backend for Home {
    fn url(&self) -> String {
        self.0.url.clone()
    }

    async fn try_invite(&self, username: &str) -> Result<String, String> {
        klenba_server::admin::invite(&self.0.state.store, username, self.0.clock.now())
            .await
            .map(|(code, _)| code)
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) {
        klenba_server::admin::set_quota(&self.0.state.store, username, quota_bytes)
            .await
            .unwrap();
    }

    async fn set_disabled(&self, username: &str, disabled: bool) {
        klenba_server::admin::set_disabled(&self.0.state.store, username, disabled)
            .await
            .unwrap();
    }

    async fn advance_clock(&self, seconds: i64) {
        self.0.clock.advance(seconds);
    }

    async fn add_namespace(&self, namespace: NamespaceId, owner: UserId) {
        let mut tx = self.0.state.store.write_accounts().await.unwrap();
        tx.insert_namespace(namespace, owner).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn add_mount(&self, user: UserId, namespace: NamespaceId, path: &str) {
        let mut tx = self.0.state.store.write_accounts().await.unwrap();
        tx.insert_mount(user, namespace, path).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn address_header(&self) -> &'static str {
        "X-Forwarded-For"
    }

    /// The files at the top of the data directory: the database, and its secret.
    fn stored_files(&self) -> Option<Vec<PathBuf>> {
        let files = std::fs::read_dir(self.0.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect();
        Some(files)
    }
}

// The suite signs in from many addresses, as a proxy on this machine would report them.
klenba_api_conformance::api_conformance!(async {
    Home(TestServer::start_with(vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]).await)
});
