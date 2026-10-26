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
use klenba_core::keys::{Argon2Params, KeyBundle, NamespaceKeys, NewAccount, create_account};
use klenba_core::metadata::EntryKind;
use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId, UserId};
use klenba_protocol::{ChunkRef, DeviceSession, LoginRequest, Op, SignupRequest};

pub mod accounts;
pub mod chunks;
pub mod end_to_end;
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

    /// Every file the server keeps its data in, or None where they cannot be read, as on
    /// Cloudflare.
    fn stored_files(&self) -> Option<Vec<PathBuf>>;

    /// Adds a namespace owned by `owner`, as a shared folder would be.
    async fn add_namespace(&self, namespace: NamespaceId, owner: UserId);

    /// Mounts `namespace` for `user` at `path`.
    async fn add_mount(&self, user: UserId, namespace: NamespaceId, path: &str);

    /// The request header the server takes a client's address from, as its proxy sets
    /// it: how a test signs in from many addresses.
    fn address_header(&self) -> &'static str;

    // ---- Provided: talking to the server as a client would ------------------------------

    /// The HTTP client every request goes through, with any headers the backend needs
    /// on each.
    fn http(&self) -> reqwest::Client {
        reqwest::Client::new()
    }

    fn client(&self) -> Client {
        Client::with_http(self.url(), self.http()).expect("a valid server URL")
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
    /// The keys of the user's root namespace, unlocked with the password.
    pub fn namespace_keys(&self) -> NamespaceKeys {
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
    pub fn encrypt_file(&self, data: &[u8]) -> Vec<(ChunkId, Vec<u8>)> {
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

/// `len` bytes that look random, the same for the same `state`.
pub fn pseudo_random(len: usize, mut state: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Creates a file in the root folder, named by `name`, made of `chunks`.
pub fn file_op(entry: EntryId, name: u8, chunks: &[(ChunkId, Vec<u8>)]) -> Op {
    Op::Create {
        entry_id: entry,
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([name; 32]),
        encrypted_metadata: vec![1, 2, 3],
        chunks: chunks
            .iter()
            .map(|(id, e)| ChunkRef {
                id: *id,
                len: e.len() as u32,
            })
            .collect(),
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
            ten_failures_throttle_the_address_until_the_window_passes,
            failures_for_a_username_never_refuse_the_right_key,
            the_recovery_key_fetches_the_bundle,
            wrong_recovery_keys_and_unknown_users_look_the_same,
            a_username_no_account_could_have_is_answered_as_unknown,
            recovery_bundle_guessing_is_throttled_and_disabled_users_refused,
        );
        $crate::__api_cases!(chunks, $make, [$(#[$attr])*];
            upload_resume_download_and_write_once,
            bad_uploads_are_refused_and_store_nothing,
            an_interrupted_upload_stores_nothing,
            quotas_refuse_uploads_that_would_exceed_them,
            a_zero_quota_keeps_downloads_and_refuses_every_upload,
            the_quota_is_the_namespace_owners,
            chunks_are_per_namespace_and_other_namespaces_are_forbidden,
            missing_chunk_checks_are_limited_and_answer_each_id_once,
        );
        $crate::__api_cases!(sync, $make, [$(#[$attr])*];
            revisions_come_in_pages_of_a_thousand,
            commit_limits,
            feed_queries_are_checked,
            every_revision_over_http,
            commit_and_pull_over_http,
            wait_returns_at_once_when_already_behind,
            wait_is_woken_by_another_devices_commit,
            wait_on_two_namespaces_is_woken_by_either,
            wait_times_out_with_nothing,
        );
        $crate::__api_cases!(end_to_end, $make, [$(#[$attr])*];
            two_devices_share_a_file_through_the_server,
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
