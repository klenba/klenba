//! A real server for tests, on a random local port with a temporary data directory and a
//! clock the test controls. Enabled by the `test-support` feature; used by this crate's
//! own tests and by the client's.

use std::net::{IpAddr, SocketAddr};

use crate::clock::Clock;
use crate::config::Config;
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
}

impl TestServer {
    pub async fn start() -> TestServer {
        Self::start_with(Vec::new()).await
    }

    /// With these addresses trusted as reverse proxies.
    pub async fn start_with(trusted_proxies: Vec<IpAddr>) -> TestServer {
        let dir = tempfile::tempdir().expect("temporary directory");
        datadir::init(dir.path())
            .await
            .expect("init data directory");
        let data = datadir::open(dir.path())
            .await
            .expect("open data directory");
        let clock = Clock::manual(START);
        let config = Config {
            listen: "127.0.0.1:0".parse().expect("valid address"),
            data_dir: dir.path().to_path_buf(),
            trusted_proxies,
        };
        let state = AppState::new(data, clock.clone(), &config);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local address");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let serving = state.clone();
        tokio::spawn(async move {
            crate::serve(serving, listener, async {
                let _ = rx.await;
            })
            .await
            .expect("serve");
        });
        TestServer {
            url: format!("http://{addr}"),
            addr,
            state,
            clock,
            dir,
            shutdown: Some(tx),
        }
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
