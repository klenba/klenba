//! The HTTP API's black-box tests, written once and run against every server that serves
//! the API: the home server, in-process, and the Worker, under `wrangler dev`. A server
//! that passes them answers clients the same way.
//!
//! A backend gives the tests its URL and the few things the API cannot do: invite, set a
//! quota, disable a user, move the clock, and say where it keeps its data ([`Backend`]).
//! Its tests then run every case with [`api_conformance!`]. Each case is a public,
//! generic `async fn case<B: Backend>(server: B)` in [`accounts`] or [`sync`], talking to
//! the server through the real API client, as a client would.

#![allow(async_fn_in_trait)]

use std::path::PathBuf;

use klenba_client::api::{ApiError, Client};
use klenba_core::keys::{Argon2Params, KeyBundle, NewAccount, create_account};
use klenba_core::{NamespaceId, UserId};
use klenba_protocol::{DeviceSession, LoginRequest, SignupRequest};

pub mod accounts;
pub mod sync;

/// A server under test, and what its owner can do to it.
pub trait Backend {
    /// The URL clients use, with any path prefix the backend needs.
    fn url(&self) -> String;

    /// What the owner's invite command does: the invite code, or why it was refused.
    async fn try_invite(&self, username: &str) -> Result<String, String>;

    /// Sets a user's quota in bytes; None for unlimited.
    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>);

    async fn set_disabled(&self, username: &str, disabled: bool);

    /// Moves the server's clock forward.
    async fn advance_clock(&self, seconds: i64);

    /// Every file the server keeps its data in.
    fn stored_files(&self) -> Vec<PathBuf>;

    // ---- Provided: talking to the server as a client would ------------------------------

    fn client(&self) -> Client {
        Client::new(self.url()).expect("a valid server URL")
    }

    async fn invite(&self, username: &str) -> String {
        self.try_invite(username).await.expect("invite")
    }

    /// Invites `username` and signs them up with `password`.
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
    pub fn bundle(&self) -> KeyBundle {
        self.keys.bundle.clone()
    }

    pub fn password_auth(&self) -> [u8; 32] {
        *self.keys.password_auth_key.as_bytes()
    }
}

/// The HTTP status of an API error.
pub fn status(e: &ApiError) -> u16 {
    e.status().expect("an HTTP error status")
}

/// Runs every case against a backend. `$make` is an async expression giving a fresh
/// backend for each case. Attributes after it go on every test, such as `#[ignore]` for
/// a backend that needs tools a plain `cargo test` may not have.
#[macro_export]
macro_rules! api_conformance {
    ($make:expr $(, #[$attr:meta])* $(,)?) => {
        $crate::__api_cases!(accounts, $make, [$(#[$attr])*];
            invites_can_be_looked_up_until_used_or_expired,
            invite_usernames_are_checked,
            signup_checks_the_bundle_against_the_invite,
            the_server_stores_only_hashes_of_secrets,
            prelogin_gives_the_real_salt_or_a_stable_fake_one,
            login_right_wrong_unknown_and_disabled,
            device_tokens_and_revocation,
            password_change,
            recovery_key_regeneration,
            recover_sets_a_new_password_and_keeps_other_devices,
            ten_failures_throttle_the_username_until_the_window_passes,
            the_recovery_key_fetches_the_bundle,
            wrong_recovery_keys_and_unknown_users_look_the_same,
            recovery_bundle_guessing_is_throttled_and_disabled_users_refused,
        );
        $crate::__api_cases!(sync, $make, [$(#[$attr])*];
            revisions_come_in_pages_of_a_thousand,
            commit_limits,
        );
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __api_cases {
    ($suite:ident, $make:expr, $attrs:tt; $($case:ident),* $(,)?) => {
        mod $suite {
            #[allow(unused_imports)]
            use super::*;
            $($crate::__api_case!($suite, $make, $attrs, $case);)*
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __api_case {
    ($suite:ident, $make:expr, [$($attr:tt)*], $case:ident) => {
        #[tokio::test]
        $($attr)*
        async fn $case() {
            $crate::$suite::$case($make.await).await;
        }
    };
}
