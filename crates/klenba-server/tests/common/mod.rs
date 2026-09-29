//! Client-side helpers on top of `klenba_server::testing::TestServer`.

#![allow(dead_code)]

use klenba_client::api::Client;
pub use klenba_server::testing::TestServer;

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

/// Talking to a test server as a client would.
#[allow(async_fn_in_trait)]
pub trait ServerExt {
    fn client(&self) -> Client;
    async fn signup(&self, username: &str, password: &str) -> Account;
    async fn redeem(&self, code: &str, password: &str) -> Account;
    async fn login(&self, account: &Account, device: &str) -> Client;
}

impl ServerExt for TestServer {
    fn client(&self) -> Client {
        Client::new(&self.url).unwrap()
    }

    async fn signup(&self, username: &str, password: &str) -> Account {
        let code = self.invite(username).await;
        self.redeem(&code, password).await
    }

    /// Signs up with an existing invite code, as a client would.
    async fn redeem(&self, code: &str, password: &str) -> Account {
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
    async fn login(&self, account: &Account, device: &str) -> Client {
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
