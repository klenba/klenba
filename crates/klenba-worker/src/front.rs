//! The API's front door: the home server's JSON routes under `/v1`, answered by
//! composing calls to the Accounts object and the namespace objects. Chunk bytes and
//! `wait` are not here yet. The admin routes are the owner's, behind an admin token.
//!
//! The Worker reads every request's body whole before it gets here (see `fetch`): an
//! answer sent while a client is still sending makes workerd reset the Worker, failing
//! other requests in flight. Nothing here panics; every error is an `ErrorBody`.

use std::net::{IpAddr, Ipv4Addr};

use klenba_core::NamespaceId;
use klenba_protocol::limits::MAX_JSON_BODY;
use klenba_protocol::*;
use klenba_rules::accounts::sha256;
use klenba_rules::error::{ApiError, ApiResult};
use serde::Serialize;
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;
use worker::{Env, Method, Request, Response};

use crate::accounts::Session;
use crate::stubs::{AccountsStub, NamespaceStub, namespace_id};
use crate::wire::internal;

/// The secret holding the admin token. Without it, the admin routes are not there.
pub const ADMIN_TOKEN: &str = "KLENBA_ADMIN_TOKEN";

/// A route, as the method and path name it.
#[derive(Debug, PartialEq, Eq)]
pub enum Route<'a> {
    Health,
    Invite(&'a str),
    Signup,
    Prelogin,
    Login,
    Recover,
    RecoverBundle,
    Account,
    PasswordChange,
    RecoveryKeyChange,
    Devices,
    RevokeDevice(&'a str),
    Missing(&'a str),
    Changes(&'a str),
    Revisions(&'a str),
    Commit(&'a str),
    AdminInvite,
    AdminUsers,
    AdminDisabled(&'a str),
    AdminQuota(&'a str),
    NotFound,
}

impl Route<'_> {
    fn is_admin(&self) -> bool {
        matches!(
            self,
            Route::AdminInvite | Route::AdminUsers | Route::AdminDisabled(_) | Route::AdminQuota(_)
        )
    }
}

/// The route for `method` and `path`, which starts with `/v1/` for every route there is.
pub fn route<'a>(method: &Method, path: &'a str) -> Route<'a> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        (Method::Get, ["v1", "health"]) => Route::Health,
        (Method::Get, ["v1", "invites", code]) => Route::Invite(code),
        (Method::Post, ["v1", "signup"]) => Route::Signup,
        (Method::Post, ["v1", "prelogin"]) => Route::Prelogin,
        (Method::Post, ["v1", "login"]) => Route::Login,
        (Method::Post, ["v1", "recover"]) => Route::Recover,
        (Method::Post, ["v1", "recover", "bundle"]) => Route::RecoverBundle,
        (Method::Get, ["v1", "account"]) => Route::Account,
        (Method::Put, ["v1", "account", "password"]) => Route::PasswordChange,
        (Method::Put, ["v1", "account", "recovery-key"]) => Route::RecoveryKeyChange,
        (Method::Get, ["v1", "devices"]) => Route::Devices,
        (Method::Delete, ["v1", "devices", device]) => Route::RevokeDevice(device),
        (Method::Post, ["v1", "namespaces", ns, "chunks", "missing"]) => Route::Missing(ns),
        (Method::Get, ["v1", "namespaces", ns, "changes"]) => Route::Changes(ns),
        (Method::Get, ["v1", "namespaces", ns, "revisions"]) => Route::Revisions(ns),
        (Method::Post, ["v1", "namespaces", ns, "commit"]) => Route::Commit(ns),
        (Method::Post, ["v1", "admin", "invites"]) => Route::AdminInvite,
        (Method::Get, ["v1", "admin", "users"]) => Route::AdminUsers,
        (Method::Put, ["v1", "admin", "users", name, "disabled"]) => Route::AdminDisabled(name),
        (Method::Put, ["v1", "admin", "users", name, "quota"]) => Route::AdminQuota(name),
        _ => Route::NotFound,
    }
}

/// Whether a request may use the admin routes.
#[derive(Debug, PartialEq, Eq)]
pub enum AdminAccess {
    Allowed,
    /// A missing or wrong token: 401, as for a device token.
    Refused,
    /// No admin token is set: the routes are not there.
    Off,
}

/// Compares the token sent in `authorization` with the one `configured`, by their hashes
/// and in constant time.
pub fn admin_access(configured: Option<&str>, authorization: Option<&str>) -> AdminAccess {
    let Some(configured) = configured.filter(|c| !c.is_empty()) else {
        return AdminAccess::Off;
    };
    let sent = bearer(authorization).unwrap_or_default();
    let same = sha256(sent.as_bytes()).ct_eq(&sha256(configured.as_bytes()));
    if bool::from(same) && !sent.is_empty() {
        AdminAccess::Allowed
    } else {
        AdminAccess::Refused
    }
}

fn bearer(authorization: Option<&str>) -> Option<&str> {
    authorization
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The client's address, as Cloudflare reports it. Missing only outside Cloudflare; such
/// requests then share one address for throttling.
pub fn client_ip(req: &Request) -> IpAddr {
    header(req, "CF-Connecting-IP")
        .and_then(|v| v.parse().ok())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers().get(name).ok().flatten()
}

/// One request to the front door: the Worker's environment, the request and its body,
/// already read, the Accounts object to use, and the time.
pub struct Front<'a> {
    pub env: &'a Env,
    pub req: &'a Request,
    pub path: &'a str,
    pub body: &'a [u8],
    pub accounts: &'a str,
    pub now: i64,
}

impl Front<'_> {
    pub async fn answer(&self) -> ApiResult<Response> {
        let route = route(&self.req.method(), self.path);
        if route.is_admin() {
            let configured = self.env.var(ADMIN_TOKEN).ok().map(|v| v.to_string());
            let authorization = header(self.req, "Authorization");
            match admin_access(configured.as_deref(), authorization.as_deref()) {
                AdminAccess::Allowed => {}
                AdminAccess::Refused => return Err(ApiError::unauthenticated()),
                AdminAccess::Off => return Err(ApiError::not_found()),
            }
        }
        let accounts = AccountsStub::new(self.env, self.accounts)?;
        let (now, ip) = (self.now, client_ip(self.req));
        match route {
            Route::Health => {
                accounts.ping().await?;
                json(&HealthResponse {
                    status: "ok".into(),
                })
            }
            Route::Invite(code) => json(&accounts.invite_info(code.to_owned(), now).await?),
            Route::Signup => json(&accounts.signup(self.json()?, now).await?),
            Route::Prelogin => {
                let request: PreloginRequest = self.json()?;
                json(&accounts.prelogin(request.username).await?)
            }
            Route::Login => json(&accounts.login(self.json()?, ip, now).await?),
            Route::Recover => json(&accounts.recover(self.json()?, ip, now).await?),
            Route::RecoverBundle => json(&accounts.recovery_bundle(self.json()?, ip, now).await?),
            Route::Account => {
                let session = self.signed_in(&accounts).await?;
                let mut usage_bytes = 0;
                for ns in accounts.owned_namespaces(session.user).await? {
                    usage_bytes += NamespaceStub::new(self.env, ns)?.usage().await?;
                }
                json(&accounts.account(session.user, usage_bytes).await?)
            }
            Route::PasswordChange => {
                let session = self.signed_in(&accounts).await?;
                let request = self.json()?;
                json(
                    &accounts
                        .change_password(session.user, request, ip, now)
                        .await?,
                )
            }
            Route::RecoveryKeyChange => {
                let session = self.signed_in(&accounts).await?;
                let request = self.json()?;
                json(
                    &accounts
                        .change_recovery_key(session.user, request, ip, now)
                        .await?,
                )
            }
            Route::Devices => {
                let session = self.signed_in(&accounts).await?;
                json(&accounts.devices(session.user, session.device).await?)
            }
            Route::RevokeDevice(device) => {
                let session = self.signed_in(&accounts).await?;
                let device = DeviceId::from_hex(device).ok_or_else(ApiError::not_found)?;
                accounts.revoke_device(session.user, device).await?;
                no_content()
            }
            Route::Missing(ns) => {
                let session = self.signed_in(&accounts).await?;
                let request: MissingChunksRequest = self.json()?;
                let ns = self.namespace(&session, ns)?;
                json(&ns.missing(request.ids).await?)
            }
            Route::Changes(ns) => {
                let session = self.signed_in(&accounts).await?;
                let (since, limit) = self.page()?;
                json(&self.namespace(&session, ns)?.changes(since, limit).await?)
            }
            Route::Revisions(ns) => {
                let session = self.signed_in(&accounts).await?;
                let (since, limit) = self.page()?;
                json(
                    &self
                        .namespace(&session, ns)?
                        .revisions(since, limit)
                        .await?,
                )
            }
            Route::Commit(ns) => {
                let session = self.signed_in(&accounts).await?;
                let request: CommitRequest = self.json()?;
                let ns = self.namespace(&session, ns)?;
                json(&ns.commit(session.device, now, request.ops).await?)
            }
            Route::AdminInvite => {
                let request: AdminInviteRequest = self.json()?;
                json(&accounts.admin_invite(request.username, now).await?)
            }
            Route::AdminUsers => {
                let mut users = Vec::new();
                for listed in accounts.admin_users().await? {
                    let mut usage_bytes = 0;
                    for ns in listed.namespaces {
                        usage_bytes += NamespaceStub::new(self.env, ns)?.usage().await?;
                    }
                    users.push(AdminUser {
                        username: listed.username,
                        disabled: listed.disabled,
                        usage_bytes,
                        quota_bytes: listed.quota_bytes,
                        devices: listed.devices,
                    });
                }
                json(&AdminUsersResponse { users })
            }
            Route::AdminDisabled(name) => {
                let request: AdminDisabledRequest = self.json()?;
                accounts
                    .admin_set_disabled(name.to_owned(), request.disabled)
                    .await?;
                no_content()
            }
            Route::AdminQuota(name) => {
                let request: AdminQuotaRequest = self.json()?;
                accounts
                    .admin_set_quota(name.to_owned(), request.quota_bytes)
                    .await?;
                no_content()
            }
            Route::NotFound => Err(ApiError::not_found()),
        }
    }

    /// The body as JSON of type `T`: 413 when it is too large, and 400 for anything else,
    /// as the home server answers.
    fn json<T: DeserializeOwned>(&self) -> ApiResult<T> {
        if self.body.len() > MAX_JSON_BODY {
            return Err(ApiError::new(ErrorCode::TooLarge, "length limit exceeded"));
        }
        let content_type = header(self.req, "Content-Type").unwrap_or_default();
        if !content_type.starts_with("application/json") {
            return Err(ApiError::malformed(
                "Expected request with `Content-Type: application/json`",
            ));
        }
        serde_json::from_slice(self.body).map_err(|e| {
            ApiError::malformed(format!(
                "Failed to deserialize the JSON body into the target type: {e}"
            ))
        })
    }

    /// The device signed in by the request's token.
    async fn signed_in(&self, accounts: &AccountsStub) -> ApiResult<Session> {
        let authorization = header(self.req, "Authorization");
        let token = bearer(authorization.as_deref()).ok_or_else(ApiError::unauthenticated)?;
        accounts.authenticate(token.to_owned(), self.now).await
    }

    /// The namespace named in the path, once it is known to be mounted for the user.
    fn namespace(&self, session: &Session, text: &str) -> ApiResult<NamespaceStub> {
        let ns: NamespaceId = namespace_id(text)?;
        if !session.mounts.contains(&ns) {
            return Err(ApiError::forbidden(
                "that namespace is not mounted for this user",
            ));
        }
        NamespaceStub::new(self.env, ns)
    }

    /// A feed's `?since=N&limit=M`: `since` defaults to 0, and neither may be malformed.
    fn page(&self) -> ApiResult<(u64, Option<u32>)> {
        let url = self.req.url().map_err(internal)?;
        let (mut since, mut limit) = (0, None);
        for (key, value) in url.query_pairs() {
            let malformed =
                |_| ApiError::malformed(format!("Failed to deserialize query string: {key}"));
            match key.as_ref() {
                "since" => since = value.parse().map_err(malformed)?,
                "limit" => limit = Some(value.parse().map_err(malformed)?),
                _ => {}
            }
        }
        Ok((since, limit))
    }
}

fn json<T: Serialize>(value: &T) -> ApiResult<Response> {
    Response::from_json(value).map_err(internal)
}

fn no_content() -> ApiResult<Response> {
    Ok(Response::empty().map_err(internal)?.with_status(204))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        let ns = "000102030405060708090a0b0c0d0e0f";
        let commit = format!("/v1/namespaces/{ns}/commit");
        assert_eq!(route(&Method::Get, "/v1/health"), Route::Health);
        assert_eq!(route(&Method::Post, &commit), Route::Commit(ns));
        assert_eq!(
            route(&Method::Get, &commit),
            Route::NotFound,
            "wrong method"
        );
        assert_eq!(
            route(&Method::Put, "/v1/admin/users/bob/quota"),
            Route::AdminQuota("bob")
        );
        for path in ["/", "/v1", "/v1/health/", "/ns/x/seq", "/v2/health"] {
            assert_eq!(route(&Method::Get, path), Route::NotFound, "{path}");
        }
    }

    #[test]
    fn the_admin_token_is_checked_by_its_hash() {
        let token = Some("a long and random token");
        assert_eq!(
            admin_access(token, Some("Bearer a long and random token")),
            AdminAccess::Allowed
        );
        for sent in [
            None,
            Some(""),
            Some("Bearer "),
            Some("a long and random token"),
            Some("Bearer a long and random toke"),
            Some("Bearer another token"),
        ] {
            assert_eq!(admin_access(token, sent), AdminAccess::Refused, "{sent:?}");
        }
        for configured in [None, Some("")] {
            assert_eq!(
                admin_access(configured, Some("Bearer anything")),
                AdminAccess::Off
            );
        }
    }
}
