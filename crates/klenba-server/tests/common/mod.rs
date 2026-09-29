//! A real server on a random local port, with a temporary data directory and a clock
//! the test controls.

#![allow(dead_code)]

use std::net::SocketAddr;

use klenba_client::api::Client;
use klenba_server::clock::Clock;
use klenba_server::config::Config;
use klenba_server::datadir;
use klenba_server::http::AppState;

pub const START: i64 = 1_800_000_000;

pub struct TestServer {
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
    pub async fn start_with(trusted_proxies: Vec<std::net::IpAddr>) -> TestServer {
        let dir = tempfile::tempdir().unwrap();
        datadir::init(dir.path()).await.unwrap();
        let data = datadir::open(dir.path()).await.unwrap();
        let clock = Clock::manual(START);
        let config = Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            data_dir: dir.path().to_path_buf(),
            trusted_proxies,
        };
        let state = AppState::new(data, clock.clone(), &config);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let serving = state.clone();
        tokio::spawn(async move {
            klenba_server::serve(serving, listener, async {
                let _ = rx.await;
            })
            .await
            .unwrap();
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

    pub fn client(&self) -> Client {
        Client::new(&self.url)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

use klenba_core::keys::{Argon2Params, KeyBundle, NewAccount, create_account};
use klenba_core::{NamespaceId, UserId};
use klenba_protocol::{DeviceSession, LoginRequest, SignupRequest};

/// A signed-up user and their first device.
pub struct Account {
    pub username: String,
    pub password: String,
    pub user_id: UserId,
    pub namespace_id: NamespaceId,
    pub keys: NewAccount,
    pub session: DeviceSession,
    /// Signed in as the first device.
    pub client: Client,
}

impl Account {
    /// The keys of the user's root namespace, unlocked with the password.
    pub fn namespace_keys(&self) -> klenba_core::keys::NamespaceKeys {
        let bundle = self.bundle();
        let master = bundle
            .unlock_with_password(&bundle.password_keys(&self.password).unwrap())
            .unwrap();
        bundle
            .namespace_key(&master, self.namespace_id)
            .unwrap()
            .subkeys()
    }

    /// Chunks `data` and encrypts each chunk, as a client would before uploading.
    pub fn encrypt_file(&self, data: &[u8]) -> Vec<(klenba_core::ChunkId, Vec<u8>)> {
        let keys = self.namespace_keys();
        klenba_core::chunking::chunk_all(&keys, data)
            .iter()
            .map(|c| (c.id, klenba_core::chunking::encrypt_chunk(&keys, c)))
            .collect()
    }

    pub fn bundle(&self) -> KeyBundle {
        self.keys.bundle.clone()
    }

    pub fn password_auth(&self) -> [u8; 32] {
        *self.keys.password_auth_key.as_bytes()
    }
}

impl TestServer {
    /// What `klenba-server admin invite` does.
    pub async fn invite(&self, username: &str) -> String {
        klenba_server::admin::invite(&self.state.store, username, self.clock.now())
            .await
            .unwrap()
            .0
    }

    pub async fn signup(&self, username: &str, password: &str) -> Account {
        let code = self.invite(username).await;
        self.redeem(&code, password).await
    }

    /// Signs up with an existing invite code, as a client would.
    pub async fn redeem(&self, code: &str, password: &str) -> Account {
        let info = self.client().invite(code).await.unwrap();
        let keys = create_account(
            info.user_id,
            info.namespace_id,
            password,
            Argon2Params::MINIMUM,
        )
        .unwrap();
        let session = self
            .client()
            .signup(&SignupRequest {
                invite_code: code.to_owned(),
                bundle: keys.bundle.encode(),
                password_auth_key: *keys.password_auth_key.as_bytes(),
                recovery_auth_key: *keys.recovery_auth_key.as_bytes(),
                device_name: "laptop".into(),
            })
            .await
            .unwrap();
        Account {
            username: info.username,
            password: password.to_owned(),
            user_id: info.user_id,
            namespace_id: info.namespace_id,
            client: self.client().with_token(&session.device_token),
            keys,
            session,
        }
    }

    /// Signs in again from a new device.
    pub async fn login(&self, account: &Account, device: &str) -> Client {
        let response = self
            .client()
            .login(&LoginRequest {
                username: account.username.clone(),
                password_auth_key: account.password_auth(),
                device_name: device.into(),
            })
            .await
            .unwrap();
        self.client().with_token(response.device_token)
    }
}
