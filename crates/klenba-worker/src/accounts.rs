//! The Accounts object: one for the whole server, holding users, devices, invites,
//! mounts, which user owns each namespace, the failed sign-ins and the server secret.
//!
//! Its calls are the accounts and admin rules of `klenba-rules`, one [`AccountsCall`]
//! each, run as one call ([`in_call`]). The Worker's front door makes them through
//! [`crate::stubs::AccountsStub`]. A call that needs a signed-in user takes the user ID
//! that authenticating gave, and reads the user again inside the call.

use std::net::IpAddr;

use klenba_core::{NamespaceId, UserId};
use klenba_protocol::codec::{hex, hex_vec};
use klenba_protocol::export::AccountsImport;
use klenba_protocol::*;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::store::{AccountStore, AccountTx, UserRow};
use klenba_rules::{accounts, admin};
use serde::{Deserialize, Serialize};
use worker::*;

use crate::account_store::{DoAccountStore, MIGRATIONS};
use crate::call::in_call;
use crate::sql::Sql;
use crate::wire::{answer, error, internal};

/// A call to the Accounts object.
#[derive(Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum AccountsCall {
    /// Answers `null` when the store is reachable.
    Ping,
    InviteInfo {
        code: String,
        now: i64,
    },
    Signup {
        request: SignupRequest,
        now: i64,
    },
    Prelogin {
        username: String,
    },
    Login {
        request: LoginRequest,
        ip: IpAddr,
        now: i64,
    },
    Recover {
        request: RecoverRequest,
        ip: IpAddr,
        now: i64,
    },
    RecoveryBundle {
        request: RecoverBundleRequest,
        ip: IpAddr,
        now: i64,
    },
    /// The device whose token this is: a [`Session`].
    Authenticate {
        token: String,
        now: i64,
    },
    OwnedNamespaces {
        #[serde(with = "hex")]
        user: UserId,
    },
    /// The quota an upload to `namespace` counts against: a [`QuotaInfo`], or `null`
    /// when its owner has none. 404 for a namespace nobody owns.
    NamespaceQuota {
        #[serde(with = "hex")]
        namespace: NamespaceId,
    },
    Account {
        #[serde(with = "hex")]
        user: UserId,
        usage_bytes: u64,
    },
    ChangePassword {
        #[serde(with = "hex")]
        user: UserId,
        request: PasswordChangeRequest,
        ip: IpAddr,
        now: i64,
    },
    ChangeRecoveryKey {
        #[serde(with = "hex")]
        user: UserId,
        request: RecoveryKeyChangeRequest,
        ip: IpAddr,
        now: i64,
    },
    Devices {
        #[serde(with = "hex")]
        user: UserId,
        #[serde(with = "hex")]
        current: DeviceId,
    },
    RevokeDevice {
        #[serde(with = "hex")]
        user: UserId,
        #[serde(with = "hex")]
        device: DeviceId,
    },
    AdminInvite {
        username: String,
        quota_bytes: Option<u64>,
        now: i64,
    },
    /// Every user, as [`ListedUser`]s.
    AdminUsers,
    /// Whether `username` has an account or an unused, unexpired invite.
    AdminReserved {
        username: String,
        now: i64,
    },
    AdminSetDisabled {
        username: String,
        disabled: bool,
    },
    AdminSetQuota {
        username: String,
        quota_bytes: Option<u64>,
    },
    /// The namespaces of `username`, as hex, once they may be deleted: they exist and are
    /// disabled.
    AdminDeletable {
        username: String,
    },
    /// Deletes `username`'s records, after their namespaces were purged.
    AdminDeleteRecords {
        username: String,
    },
    /// Loads a home server's accounts into an empty object (`crate::import`), or with
    /// `dry_run` says whether it would.
    ImportAccounts {
        import: AccountsImport,
        #[serde(default)]
        dry_run: bool,
    },
    /// What the object holds, for an import's report: an [`AccountsReport`].
    ImportReport,
    /// Everything the object holds, and the server secret, for a backup: an
    /// [`AccountsImport`], read in one transaction.
    Export,
}

/// The accounts' share of an import's report.
#[derive(Serialize, Deserialize)]
pub struct AccountsReport {
    pub users: u64,
    pub invites: u64,
    pub devices: u64,
    #[serde(with = "hex_vec")]
    pub namespaces: Vec<NamespaceId>,
}

/// A signed-in device: whose it is, and the namespaces mounted for its user.
#[derive(Serialize, Deserialize)]
pub struct Session {
    #[serde(with = "hex")]
    pub user: UserId,
    #[serde(with = "hex")]
    pub device: DeviceId,
    #[serde(with = "hex_vec")]
    pub mounts: Vec<NamespaceId>,
}

/// The owner's quota, and the owner's other namespaces, whose usage counts against it.
#[derive(Serialize, Deserialize)]
pub struct QuotaInfo {
    pub quota: u64,
    #[serde(with = "hex_vec")]
    pub other_namespaces: Vec<NamespaceId>,
}

/// A user in the admin listing, with the namespaces whose usage adds up to theirs.
#[derive(Serialize, Deserialize)]
pub struct ListedUser {
    pub username: String,
    pub disabled: bool,
    pub quota_bytes: Option<u64>,
    pub devices: u64,
    #[serde(with = "hex_vec")]
    pub namespaces: Vec<NamespaceId>,
}

#[durable_object]
pub struct AccountsObject {
    state: State,
    store: DoAccountStore,
    /// Why the schema could not be brought up to date, if it could not: every call is
    /// then answered 503.
    broken: Option<String>,
}

impl DurableObject for AccountsObject {
    fn new(state: State, _env: Env) -> Self {
        console_error_panic_hook::set_once();
        crate::logging::init();
        let store = DoAccountStore(Sql::new(state.storage().sql()));
        let broken = match store
            .0
            .migrate("accounts", MIGRATIONS)
            .and_then(|()| store.make_secret())
        {
            Ok(()) => None,
            Err(e) => {
                console_error!("the accounts schema did not apply: {e}");
                Some(e.to_string())
            }
        };
        AccountsObject {
            state,
            store,
            broken,
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        if self.broken.is_some() {
            return error(crate::unavailable());
        }
        // Every route reads the body before it answers.
        let body = req.bytes().await?;
        let path = req.path();
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        #[cfg(feature = "conformance")]
        {
            use crate::conformance;
            match parts.as_slice() {
                ["__conformance", "accounts", case] => {
                    return conformance::run_accounts_case(self.store.clone(), case).await;
                }
                ["__test", _, "__rollback", how] => {
                    return conformance::accounts_rollback(&self.state, &self.store, how).await;
                }
                ["__test", _, "__invites"] => return conformance::invites(&self.store),
                ["__test", _, "__namespace"] => {
                    return conformance::add_namespace(&self.store, &body).await;
                }
                ["__test", _, "__mount"] => {
                    return conformance::add_mount(&self.store, &body).await;
                }
                ["__test", _, "__clock"] => {
                    return conformance::clock(&self.store, req.method(), &body);
                }
                ["__test", _, "__export"] => return self.call(AccountsCall::Export).await,
                _ => {}
            }
        }
        if parts.as_slice() != ["call"] {
            return error(ApiError::not_found());
        }
        match serde_json::from_slice(&body) {
            Ok(call) => self.call(call).await,
            Err(e) => error(internal(format!("a malformed accounts call: {e}"))),
        }
    }
}

/// The user a signed-in device belongs to: 401 if they are gone.
async fn user(store: &DoAccountStore, id: UserId) -> ApiResult<UserRow> {
    store
        .read_accounts()
        .await?
        .user(id)
        .await?
        .ok_or_else(ApiError::unauthenticated)
}

impl AccountsObject {
    async fn call(&self, call: AccountsCall) -> Result<Response> {
        let s = self.store.clone();
        macro_rules! run {
            ($body:expr) => {
                answer(in_call(&self.state, &self.store.0, async move { $body }).await?)
            };
        }
        match call {
            AccountsCall::Ping => run!(s.read_accounts().await?.ping().await.map_err(Into::into)),
            AccountsCall::InviteInfo { code, now } => {
                run!(accounts::invite_info(&s, &code, now).await)
            }
            AccountsCall::Signup { request, now } => {
                run!(accounts::signup(&s, &request, now).await)
            }
            AccountsCall::Prelogin { username } => {
                let secret = self.store.secret().map_err(internal);
                run!(accounts::prelogin(&s, &secret?, &username).await)
            }
            AccountsCall::Login { request, ip, now } => {
                run!(accounts::login(&s, ip, &request, now).await)
            }
            AccountsCall::Recover { request, ip, now } => {
                run!(accounts::recover(&s, ip, &request, now).await)
            }
            AccountsCall::RecoveryBundle { request, ip, now } => {
                run!(accounts::recovery_bundle(&s, ip, &request, now).await)
            }
            AccountsCall::Authenticate { token, now } => run!({
                let signed_in = accounts::authenticate(&s, &token, now).await?;
                Ok(Session {
                    user: signed_in.user.id,
                    device: signed_in.device.id,
                    mounts: signed_in.mounts,
                })
            }),
            AccountsCall::OwnedNamespaces { user: id } => run!({
                let owned = accounts::owned_namespaces(&s, id).await?;
                Ok(owned.iter().map(NamespaceId::to_hex).collect::<Vec<_>>())
            }),
            AccountsCall::NamespaceQuota { namespace } => run!({
                let owner = accounts::namespace_quota(&s, namespace).await?;
                Ok(owner.map(|o| QuotaInfo {
                    quota: o.quota,
                    other_namespaces: o.other_namespaces,
                }))
            }),
            AccountsCall::Account {
                user: id,
                usage_bytes,
            } => run!({
                let user = user(&s, id).await?;
                accounts::account(&s, &user, usage_bytes).await
            }),
            AccountsCall::ChangePassword {
                user: id,
                request,
                ip,
                now,
            } => run!({
                let user = user(&s, id).await?;
                accounts::change_password(&s, ip, &user, &request, now).await
            }),
            AccountsCall::ChangeRecoveryKey {
                user: id,
                request,
                ip,
                now,
            } => run!({
                let user = user(&s, id).await?;
                accounts::change_recovery_key(&s, ip, &user, &request, now).await
            }),
            AccountsCall::Devices { user: id, current } => run!({
                let user = user(&s, id).await?;
                accounts::devices(&s, &user, current).await
            }),
            AccountsCall::RevokeDevice { user: id, device } => run!({
                let user = user(&s, id).await?;
                accounts::revoke_device(&s, &user, device).await
            }),
            AccountsCall::AdminInvite {
                username,
                quota_bytes,
                now,
            } => run!({
                let (code, expires_at) = admin::invite(&s, &username, quota_bytes, now).await?;
                Ok(AdminInviteResponse { code, expires_at })
            }),
            AccountsCall::AdminUsers => run!({
                let users = admin::users(&s).await?;
                Ok(users
                    .into_iter()
                    .map(|(user, namespaces)| ListedUser {
                        username: user.username,
                        disabled: user.disabled,
                        quota_bytes: user.quota_bytes,
                        devices: user.devices,
                        namespaces,
                    })
                    .collect::<Vec<_>>())
            }),
            AccountsCall::AdminReserved { username, now } => {
                run!(admin::username_reserved(&s, &username, now).await)
            }
            AccountsCall::AdminSetDisabled { username, disabled } => {
                run!(admin::set_disabled(&s, &username, disabled).await)
            }
            AccountsCall::AdminSetQuota {
                username,
                quota_bytes,
            } => {
                run!(admin::set_quota(&s, &username, quota_bytes).await)
            }
            AccountsCall::AdminDeletable { username } => run!({
                let (_, owned) = admin::deletable(&s, &username).await?;
                Ok(owned.iter().map(NamespaceId::to_hex).collect::<Vec<_>>())
            }),
            AccountsCall::AdminDeleteRecords { username } => {
                run!(admin::delete_records(&s, &username).await)
            }
            AccountsCall::ImportAccounts { import, dry_run } => {
                run!(crate::import::import_accounts(s, import, dry_run).await)
            }
            AccountsCall::ImportReport => run!({
                let rows = s.export_rows()?;
                Ok(AccountsReport {
                    users: rows.users.len() as u64,
                    invites: rows.invites.len() as u64,
                    devices: rows.devices.len() as u64,
                    namespaces: rows.owners.iter().map(|o| o.namespace).collect(),
                })
            }),
            AccountsCall::Export => run!(Ok(AccountsImport {
                secret: s.secret()?,
                accounts: s.export_rows()?,
            })),
        }
    }
}
