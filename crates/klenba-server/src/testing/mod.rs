//! A real server for tests, on a random local port with a temporary data directory and a
//! clock the test controls. Enabled by the `test-support` feature; used by this crate's
//! own tests and by the client's.

use std::net::{IpAddr, SocketAddr};

mod bucket;

pub use bucket::TestBucket;

use crate::clock::Clock;
use crate::config::{ChunkStore, Config};
use crate::datadir;
use crate::http::AppState;

/// Where every test server's clock starts.
pub const START: i64 = 1_800_000_000;

pub struct TestServer {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    pub addr: SocketAddr,
    pub state: AppState,
    pub clock: Clock,
    pub dir: tempfile::TempDir,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    serving: Option<tokio::task::JoinHandle<()>>,
}

/// Serves `state` on `listener` until the returned sender fires.
fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        crate::serve(state, listener, async {
            let _ = rx.await;
        })
        .await
        .expect("serve");
    });
    (tx, serving)
}

impl TestServer {
    pub async fn start() -> TestServer {
        Self::start_with(Vec::new()).await
    }

    /// With these addresses trusted as reverse proxies.
    pub async fn start_with(trusted_proxies: Vec<IpAddr>) -> TestServer {
        Self::start_full(trusted_proxies, ChunkStore::Disk).await
    }

    /// Keeping chunks in `bucket` instead of the data directory.
    pub async fn start_on(bucket: &TestBucket) -> TestServer {
        Self::start_full(Vec::new(), ChunkStore::S3(bucket.settings())).await
    }

    /// On the data directory `dir` as it is, such as one a backup was restored into,
    /// keeping chunks in `bucket`.
    pub async fn start_in(dir: tempfile::TempDir, bucket: &TestBucket) -> TestServer {
        Self::start_on_dir(dir, Vec::new(), ChunkStore::S3(bucket.settings())).await
    }

    async fn start_full(trusted_proxies: Vec<IpAddr>, chunk_store: ChunkStore) -> TestServer {
        let dir = tempfile::tempdir().expect("temporary directory");
        datadir::init(dir.path())
            .await
            .expect("init data directory");
        Self::start_on_dir(dir, trusted_proxies, chunk_store).await
    }

    async fn start_on_dir(
        dir: tempfile::TempDir,
        trusted_proxies: Vec<IpAddr>,
        chunk_store: ChunkStore,
    ) -> TestServer {
        let data = datadir::open(dir.path(), &chunk_store)
            .await
            .expect("open data directory");
        let clock = Clock::manual(START);
        let config = Config {
            listen: "127.0.0.1:0".parse().expect("valid address"),
            data_dir: dir.path().to_path_buf(),
            trusted_proxies,
            chunk_store,
            backup_key: None,
        };
        let state = AppState::new(data, clock.clone(), &config);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local address");
        let (tx, serving) = serve(state.clone(), listener);
        TestServer {
            url: format!("http://{addr}"),
            addr,
            state,
            clock,
            dir,
            shutdown: Some(tx),
            serving: Some(serving),
        }
    }

    /// Stops serving, as a server that went away would; waits for open requests to end.
    pub async fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(serving) = self.serving.take() {
            let _ = serving.await;
        }
    }

    /// Serves the same data at the same address again.
    pub async fn restart(&mut self) {
        let listener = tokio::net::TcpListener::bind(self.addr)
            .await
            .expect("bind the same address again");
        let (tx, serving) = serve(self.state.clone(), listener);
        self.shutdown = Some(tx);
        self.serving = Some(serving);
    }

    /// A new server process on the same data directory, at a new address: whatever was
    /// kept only in memory starts again, as after a restart. Chunks on disk, and no
    /// trusted proxies.
    pub async fn reopen(mut self) -> TestServer {
        self.stop().await;
        let dir = std::mem::replace(
            &mut self.dir,
            tempfile::tempdir().expect("temporary directory"),
        );
        drop(self);
        Self::start_on_dir(dir, Vec::new(), ChunkStore::Disk).await
    }

    /// What `klenba-server admin invite` does: returns the invite code.
    pub async fn invite(&self, username: &str) -> String {
        crate::admin::invite(&self.state.store, username, self.clock.now())
            .await
            .expect("invite")
            .0
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}
