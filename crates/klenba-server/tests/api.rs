//! The shared API suite (`klenba-api-conformance`) against the home server.

use std::path::PathBuf;

use klenba_api_conformance::Backend;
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

    /// The files at the top of the data directory: the database, and its secret.
    fn stored_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.0.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect()
    }
}

klenba_api_conformance::api_conformance!(async { Home(TestServer::start().await) });
