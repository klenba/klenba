//! The API's front door: the home server's JSON routes under `/v1`, answered by
//! composing calls to the Accounts object and the namespace objects. Chunk bytes and
//! `wait` are not here yet. The admin routes are the owner's, behind an admin token.
//!
//! The Worker reads every request's body whole before it gets here (see `fetch`): an
//! answer sent while a client is still sending makes workerd reset the Worker, failing
//! other requests in flight. Nothing here panics; every error is an `ErrorBody`.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use klenba_core::{ChunkId, NamespaceId, envelope};
use klenba_protocol::export::{ImportReport, NamespaceExport};
use klenba_protocol::limits::{MAX_CHUNK_BODY, MAX_JSON_BODY, WAIT_DEFAULT_SECS, WAIT_MAX_SECS};
use klenba_protocol::*;
use klenba_rules::accounts::sha256;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::namespace::{QuotaLimit, RecordOutcome};
use serde::Serialize;
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;
use worker::{Date, Delay, Env, Method, Request, Response, console_warn};

use crate::accounts::Session;
use crate::backup;
use crate::body::{Body, drain};
use crate::r2::Chunks;
use crate::routes::Quota;
use crate::stubs::{AccountsStub, NamespaceStub, namespace_id};
use crate::wire::internal;

/// How often `wait` checks whether a namespace has moved past its cursor: a change
/// reaches the other devices within about this long.
pub const WAIT_CHECK: Duration = Duration::from_secs(10);

/// The secret holding the admin token. Without it, the admin routes are not there.
pub const ADMIN_TOKEN: &str = "KLENBA_ADMIN_TOKEN";

/// The secret holding the provisioning token: it creates invites, sets quotas and reads the
/// user list, and does nothing else. Without it, no such token is accepted.
pub const PROVISIONING_TOKEN: &str = "KLENBA_PROVISIONING_TOKEN";

/// The secret holding the deletion token: it disables and deletes users, and does nothing
/// else. Without it, no such token is accepted.
pub const DELETION_TOKEN: &str = "KLENBA_DELETION_TOKEN";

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
    Upload(&'a str, &'a str),
    Download(&'a str, &'a str),
    Wait,
    AdminInvite,
    AdminUsers,
    AdminReserved(&'a str),
    AdminDisabled(&'a str),
    AdminQuota(&'a str),
    AdminDeleteUser(&'a str),
    AdminImportAccounts,
    AdminImportNamespace(&'a str),
    AdminImportReport,
    AdminBackups,
    AdminBackup,
    AdminBackupCheck(&'a str),
    AdminBackupRestore(&'a str),
    NotFound,
}

impl Route<'_> {
    /// Whether the route streams the request's body on, rather than having it read whole
    /// first: an upload's goes into R2, so the Worker never holds up to 8 MiB at once.
    pub fn streams_body(&self) -> bool {
        matches!(self, Route::Upload(..))
    }

    /// The route's name in the request log (`logging::request`): fixed for the route,
    /// so it never carries what its path does, such as an invite code, a username or an ID.
    pub fn name(&self) -> &'static str {
        match self {
            Route::Health => "health",
            Route::Invite(_) => "invite",
            Route::Signup => "signup",
            Route::Prelogin => "prelogin",
            Route::Login => "login",
            Route::Recover => "recover",
            Route::RecoverBundle => "recover_bundle",
            Route::Account => "account",
            Route::PasswordChange => "password_change",
            Route::RecoveryKeyChange => "recovery_key_change",
            Route::Devices => "devices",
            Route::RevokeDevice(_) => "revoke_device",
            Route::Missing(_) => "missing",
            Route::Changes(_) => "changes",
            Route::Revisions(_) => "revisions",
            Route::Commit(_) => "commit",
            Route::Upload(..) => "upload",
            Route::Download(..) => "download",
            Route::Wait => "wait",
            Route::AdminInvite => "admin_invite",
            Route::AdminUsers => "admin_users",
            Route::AdminReserved(_) => "admin_reserved",
            Route::AdminDisabled(_) => "admin_disabled",
            Route::AdminQuota(_) => "admin_quota",
            Route::AdminDeleteUser(_) => "admin_delete_user",
            Route::AdminImportAccounts => "admin_import_accounts",
            Route::AdminImportNamespace(_) => "admin_import_namespace",
            Route::AdminImportReport => "admin_import_report",
            Route::AdminBackups => "admin_backups",
            Route::AdminBackup => "admin_backup",
            Route::AdminBackupCheck(_) => "admin_backup_check",
            Route::AdminBackupRestore(_) => "admin_backup_restore",
            Route::NotFound => "not_found",
        }
    }

    /// Which token opens this route, if it is an admin route.
    pub fn admin_scope(&self) -> Option<Scope> {
        match self {
            Route::AdminInvite
            | Route::AdminUsers
            | Route::AdminReserved(_)
            | Route::AdminQuota(_) => Some(Scope::Provisioning),
            Route::AdminDisabled(_) | Route::AdminDeleteUser(_) => Some(Scope::Deletion),
            Route::AdminImportAccounts
            | Route::AdminImportNamespace(_)
            | Route::AdminImportReport
            | Route::AdminBackups
            | Route::AdminBackup
            | Route::AdminBackupCheck(_)
            | Route::AdminBackupRestore(_) => Some(Scope::Owner),
            _ => None,
        }
    }
}

/// What the server holds, as an import's report: the accounts' counts, and each
/// namespace they name.
pub async fn import_report(env: &Env, accounts: &AccountsStub) -> ApiResult<ImportReport> {
    let held = accounts.import_report().await?;
    let mut namespaces = Vec::new();
    for ns in held.namespaces {
        namespaces.push(NamespaceStub::new(env, ns)?.report().await?);
    }
    Ok(ImportReport {
        users: held.users,
        invites: held.invites,
        devices: held.devices,
        namespaces,
    })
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
        (Method::Put, ["v1", "namespaces", ns, "chunks", id]) => Route::Upload(ns, id),
        (Method::Get, ["v1", "namespaces", ns, "chunks", id]) => Route::Download(ns, id),
        (Method::Post, ["v1", "wait"]) => Route::Wait,
        (Method::Post, ["v1", "admin", "invites"]) => Route::AdminInvite,
        (Method::Get, ["v1", "admin", "users"]) => Route::AdminUsers,
        (Method::Get, ["v1", "admin", "users", name, "reserved"]) => Route::AdminReserved(name),
        (Method::Put, ["v1", "admin", "users", name, "disabled"]) => Route::AdminDisabled(name),
        (Method::Put, ["v1", "admin", "users", name, "quota"]) => Route::AdminQuota(name),
        (Method::Delete, ["v1", "admin", "users", name]) => Route::AdminDeleteUser(name),
        (Method::Post, ["v1", "admin", "import", "accounts"]) => Route::AdminImportAccounts,
        (Method::Post, ["v1", "admin", "import", "namespace", ns]) => {
            Route::AdminImportNamespace(ns)
        }
        (Method::Get, ["v1", "admin", "import", "report"]) => Route::AdminImportReport,
        (Method::Get, ["v1", "admin", "backups"]) => Route::AdminBackups,
        (Method::Post, ["v1", "admin", "backups"]) => Route::AdminBackup,
        (Method::Post, ["v1", "admin", "backups", name, "check"]) => Route::AdminBackupCheck(name),
        (Method::Post, ["v1", "admin", "backups", name, "restore"]) => {
            Route::AdminBackupRestore(name)
        }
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

/// What an admin route needs. The admin token opens every route; the others open only
/// their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Only the admin token: backups, imports.
    Owner,
    /// Creating invites, setting quotas and listing users.
    Provisioning,
    /// Disabling and deleting users.
    Deletion,
}

/// The tokens the Worker is configured with. A token that is missing or empty opens
/// nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct AdminTokens<'a> {
    pub owner: Option<&'a str>,
    pub provisioning: Option<&'a str>,
    pub deletion: Option<&'a str>,
}

/// Whether the token sent in `authorization` opens a route of `scope`: the admin token
/// does, and so does the token made for that scope. Each is compared by its hash and in
/// constant time, and all are compared whatever the first answer, so the time says
/// nothing about which one was close. `Off` when no token that could open the route is
/// set: the route is not there.
pub fn scoped_access(
    tokens: &AdminTokens<'_>,
    scope: Scope,
    authorization: Option<&str>,
) -> AdminAccess {
    fn set(t: Option<&str>) -> Option<&str> {
        t.filter(|t| !t.is_empty())
    }
    let accepted = [
        set(tokens.owner),
        match scope {
            Scope::Owner => None,
            Scope::Provisioning => set(tokens.provisioning),
            Scope::Deletion => set(tokens.deletion),
        },
    ];
    if accepted.iter().all(Option::is_none) {
        return AdminAccess::Off;
    }
    let sent = bearer(authorization).unwrap_or_default();
    let sent_hash = sha256(sent.as_bytes());
    let mut same = false;
    for token in accepted.into_iter().flatten() {
        same |= bool::from(sent_hash.ct_eq(&sha256(token.as_bytes())));
    }
    if same && !sent.is_empty() {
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

fn over_quota() -> ApiError {
    ApiError::new(
        ErrorCode::OverQuota,
        "this upload would exceed the storage quota",
    )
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
    pub body: &'a Body,
    pub accounts: &'a str,
    pub now: i64,
}

impl Front<'_> {
    pub async fn answer(&self) -> ApiResult<Response> {
        let answer = self.respond().await;
        if route(&self.req.method(), self.path).streams_body() {
            drain(self.req).await;
        }
        answer
    }

    async fn respond(&self) -> ApiResult<Response> {
        let route = route(&self.req.method(), self.path);
        if let Some(scope) = route.admin_scope() {
            let secret = |name: &str| self.env.var(name).ok().map(|v| v.to_string());
            let (owner, provisioning, deletion) = (
                secret(ADMIN_TOKEN),
                secret(PROVISIONING_TOKEN),
                secret(DELETION_TOKEN),
            );
            let tokens = AdminTokens {
                owner: owner.as_deref(),
                provisioning: provisioning.as_deref(),
                deletion: deletion.as_deref(),
            };
            let authorization = header(self.req, "Authorization");
            match scoped_access(&tokens, scope, authorization.as_deref()) {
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
                    version: Some(env!("KLENBA_COMMIT").into()),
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
                    usage_bytes = u64::saturating_add(
                        usage_bytes,
                        NamespaceStub::new(self.env, ns)?.usage().await?,
                    );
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
            Route::Upload(ns, id) => {
                let session = self.signed_in(&accounts).await?;
                // Turned away before R2 reads the body: `answer` reads the rest first.
                if self.content_length()? > MAX_CHUNK_BODY as u64 {
                    return Err(ApiError::new(ErrorCode::TooLarge, "chunk body too large"));
                }
                let stub = self.namespace(&session, ns)?;
                self.upload(&accounts, &stub, namespace_id(ns)?, chunk_id(id)?)
                    .await
            }
            Route::Download(ns, id) => {
                let session = self.signed_in(&accounts).await?;
                let stub = self.namespace(&session, ns)?;
                let (ns, id) = (namespace_id(ns)?, chunk_id(id)?);
                let name = stub.chunk_name(id).await?;
                let chunks = Chunks::new(self.env).map_err(internal)?;
                let Some(bytes) = chunks.get(ns, id, &name).await.map_err(internal)? else {
                    let missing = format!("chunk {id} in namespace {ns} has a row but no bytes");
                    return Err(internal(missing));
                };
                let mut response = Response::from_body(bytes).map_err(internal)?;
                response
                    .headers_mut()
                    .set("Content-Type", "application/octet-stream")
                    .map_err(internal)?;
                Ok(response)
            }
            Route::Wait => {
                let session = self.signed_in(&accounts).await?;
                let request: WaitRequest = self.json()?;
                if request
                    .cursors
                    .keys()
                    .any(|ns| !session.mounts.contains(ns))
                {
                    return Err(ApiError::forbidden(
                        "that namespace is not mounted for this user",
                    ));
                }
                json(&self.wait(&request).await?)
            }
            Route::AdminInvite => {
                let request: AdminInviteRequest = self.json()?;
                json(
                    &accounts
                        .admin_invite(request.username, request.quota_bytes, now)
                        .await?,
                )
            }
            Route::AdminUsers => {
                let mut users = Vec::new();
                for listed in accounts.admin_users().await? {
                    let mut usage_bytes = 0;
                    for ns in listed.namespaces {
                        usage_bytes = u64::saturating_add(
                            usage_bytes,
                            NamespaceStub::new(self.env, ns)?.usage().await?,
                        );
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
            Route::AdminReserved(name) => json(&AdminReservedResponse {
                reserved: accounts.admin_reserved(name.to_owned(), now).await?,
            }),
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
            Route::AdminDeleteUser(name) => {
                // The records go last: a failure part-way leaves the user disabled and in
                // place, and the call can be made again.
                for ns in accounts.admin_deletable(name.to_owned()).await? {
                    NamespaceStub::new(self.env, ns)?.purge().await?;
                }
                accounts.admin_delete_records(name.to_owned()).await?;
                no_content()
            }
            Route::AdminImportAccounts => {
                json(&accounts.import_accounts(self.json()?, false).await?)
            }
            Route::AdminImportNamespace(ns) => {
                let export: NamespaceExport = self.json()?;
                if export.id != namespace_id(ns)? {
                    return Err(ApiError::malformed("the rows are another namespace's"));
                }
                json(
                    &NamespaceStub::new(self.env, export.id)?
                        .import(&export, false)
                        .await?,
                )
            }
            Route::AdminImportReport => json(&import_report(self.env, &accounts).await?),
            Route::AdminBackups => {
                let backups = backup::list(self.env, self.accounts)
                    .await?
                    .into_iter()
                    .map(|b| AdminBackup {
                        name: b.name,
                        taken_at: b.taken_at,
                        size: b.size,
                    })
                    .collect();
                json(&AdminBackupsResponse { backups })
            }
            Route::AdminBackup => {
                let key = backup::configured_key(self.env)?.ok_or_else(backup::no_key)?;
                let (name, _) =
                    backup::take(self.env, self.accounts, &key, now, backup::Sizes::DEFAULT)
                        .await?;
                json(&AdminBackupResponse { name })
            }
            Route::AdminBackupCheck(name) => {
                let key = backup::configured_key(self.env)?.ok_or_else(backup::no_key)?;
                json(&backup::check_backup(self.env, self.accounts, &key, name).await?)
            }
            Route::AdminBackupRestore(name) => {
                let key = backup::configured_key(self.env)?.ok_or_else(backup::no_key)?;
                json(&backup::restore(self.env, self.accounts, &key, name, None).await?)
            }
            Route::NotFound => Err(ApiError::not_found()),
        }
    }

    /// Stores an uploaded chunk's bytes, streaming the body into R2, and records them in
    /// the namespace against its owner's quota, as the home server's `chunks::upload`
    /// does. Storing a chunk that is already stored changes nothing. Bytes that are not
    /// an envelope are deleted again, and answered 400.
    async fn upload(
        &self,
        accounts: &AccountsStub,
        stub: &NamespaceStub,
        ns: NamespaceId,
        id: ChunkId,
    ) -> ApiResult<Response> {
        if stub.missing(vec![id]).await?.missing.is_empty() {
            return no_content(); // Write-once: already stored.
        }
        // Checked by the length the client declared, before R2 reads a byte, so an
        // upload over quota costs nothing to store. Recording checks again.
        let quota = self.quota_for(accounts, ns).await?;
        if let Some(q) = &quota {
            let limit = QuotaLimit {
                quota: q.quota,
                used_elsewhere: q.used_elsewhere,
            };
            if limit.exceeded_by(stub.usage().await?, self.content_length()?) {
                return Err(over_quota());
            }
        }
        let chunks = Chunks::new(self.env).map_err(internal)?;
        let body = self.req.inner().body();
        let (name, size) = chunks.put_stream(ns, id, body).await.map_err(internal)?;
        let recorded = async {
            // The envelope's header is at its start, and its length check needs no more
            // than the overhead: read back that much of what was stored.
            let head = chunks.prefix(ns, id, &name, envelope::OVERHEAD as u64, size);
            envelope::parse_header(&head.await.map_err(internal)?)
                .map_err(|e| ApiError::malformed(format!("not a chunk envelope: {e}")))?;
            stub.record(id, size, &name, self.now, quota).await
        }
        .await;
        if !matches!(recorded, Ok(RecordOutcome::Recorded)) {
            // Not needed after all. A failed delete is left to the sweep.
            if let Err(e) = chunks.delete(ns, id, &name).await {
                console_warn!(
                    "could not remove chunk {id}'s unrecorded bytes ({e}); the sweep will"
                );
            }
        }
        match recorded? {
            RecordOutcome::Recorded | RecordOutcome::AlreadyStored => no_content(),
            RecordOutcome::OverQuota => Err(over_quota()),
        }
    }

    /// Answers at once with the namespaces already past their cursors; otherwise checks
    /// again every [`WAIT_CHECK`] until one is, or the timeout passes. The Worker is not
    /// billed while it sleeps, as an object holding the request would be.
    async fn wait(&self, request: &WaitRequest) -> ApiResult<WaitResponse> {
        if request.cursors.is_empty() {
            return Err(ApiError::malformed("give at least one namespace cursor"));
        }
        let timeout = request
            .timeout_s
            .unwrap_or(WAIT_DEFAULT_SECS)
            .min(WAIT_MAX_SECS);
        let deadline = Date::now().as_millis() + timeout * 1000;
        loop {
            let mut changed = Vec::new();
            for (&ns, &cursor) in &request.cursors {
                if NamespaceStub::new(self.env, ns)?.seq().await? > cursor {
                    changed.push(ns);
                }
            }
            let left = deadline.saturating_sub(Date::now().as_millis());
            if !changed.is_empty() || left == 0 {
                return Ok(WaitResponse { changed });
            }
            Delay::from(WAIT_CHECK.min(Duration::from_millis(left))).await;
        }
    }

    /// The quota an upload to `ns` counts against: its owner's, with the usage of the
    /// owner's other namespaces. None when the owner has no quota.
    async fn quota_for(
        &self,
        accounts: &AccountsStub,
        ns: NamespaceId,
    ) -> ApiResult<Option<Quota>> {
        let Some(owner) = accounts.namespace_quota(ns).await? else {
            return Ok(None);
        };
        let mut used_elsewhere = 0;
        for other in owner.other_namespaces {
            used_elsewhere = u64::saturating_add(
                used_elsewhere,
                NamespaceStub::new(self.env, other)?.usage().await?,
            );
        }
        Ok(Some(Quota {
            quota: owner.quota,
            used_elsewhere,
        }))
    }

    /// The body's length from `Content-Length`, which an upload must give: R2 stores a
    /// stream only when it knows its length.
    fn content_length(&self) -> ApiResult<u64> {
        header(self.req, "Content-Length")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| ApiError::malformed("an upload needs a Content-Length"))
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
        serde_json::from_slice(&self.body.to_vec()).map_err(|e| {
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

/// A chunk ID the front door could not read is simply not found.
fn chunk_id(text: &str) -> ApiResult<ChunkId> {
    ChunkId::from_hex(text).ok_or_else(ApiError::not_found)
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
        assert_eq!(
            route(&Method::Delete, "/v1/admin/users/bob"),
            Route::AdminDeleteUser("bob")
        );
        assert_eq!(
            route(&Method::Post, &format!("/v1/admin/import/namespace/{ns}")),
            Route::AdminImportNamespace(ns)
        );
        assert!(
            route(&Method::Get, "/v1/admin/import/report")
                .admin_scope()
                .is_some()
        );
        assert_eq!(
            route(&Method::Get, "/v1/admin/backups"),
            Route::AdminBackups
        );
        assert_eq!(
            route(&Method::Post, "/v1/admin/backups"),
            Route::AdminBackup
        );
        assert!(
            route(&Method::Post, "/v1/admin/backups")
                .admin_scope()
                .is_some()
        );
        let restore = "/v1/admin/backups/20261001T030000Z/restore";
        assert_eq!(
            route(&Method::Post, restore),
            Route::AdminBackupRestore("20261001T030000Z")
        );
        assert!(route(&Method::Post, restore).admin_scope().is_some());
        assert_eq!(
            route(&Method::Post, "/v1/admin/backups/20261001T030000Z/check"),
            Route::AdminBackupCheck("20261001T030000Z")
        );
        for path in ["/", "/v1", "/v1/health/", "/ns/x/seq", "/v2/health"] {
            assert_eq!(route(&Method::Get, path), Route::NotFound, "{path}");
        }
    }

    #[test]
    fn every_route_has_a_name_of_its_own_that_holds_nothing_from_its_path() {
        let ns = "000102030405060708090a0b0c0d0e0f";
        let id = "ff".repeat(32);
        let requests = [
            (Method::Get, "/v1/health".to_owned()),
            (Method::Get, "/v1/invites/secret-invite-code".to_owned()),
            (Method::Post, "/v1/signup".to_owned()),
            (Method::Post, "/v1/prelogin".to_owned()),
            (Method::Post, "/v1/login".to_owned()),
            (Method::Post, "/v1/recover".to_owned()),
            (Method::Post, "/v1/recover/bundle".to_owned()),
            (Method::Get, "/v1/account".to_owned()),
            (Method::Put, "/v1/account/password".to_owned()),
            (Method::Put, "/v1/account/recovery-key".to_owned()),
            (Method::Get, "/v1/devices".to_owned()),
            (Method::Delete, format!("/v1/devices/{ns}")),
            (Method::Post, format!("/v1/namespaces/{ns}/chunks/missing")),
            (Method::Get, format!("/v1/namespaces/{ns}/changes")),
            (Method::Get, format!("/v1/namespaces/{ns}/revisions")),
            (Method::Post, format!("/v1/namespaces/{ns}/commit")),
            (Method::Put, format!("/v1/namespaces/{ns}/chunks/{id}")),
            (Method::Get, format!("/v1/namespaces/{ns}/chunks/{id}")),
            (Method::Post, "/v1/wait".to_owned()),
            (Method::Post, "/v1/admin/invites".to_owned()),
            (Method::Get, "/v1/admin/users".to_owned()),
            (
                Method::Get,
                "/v1/admin/users/secret-username/reserved".to_owned(),
            ),
            (
                Method::Put,
                "/v1/admin/users/secret-username/disabled".to_owned(),
            ),
            (
                Method::Put,
                "/v1/admin/users/secret-username/quota".to_owned(),
            ),
            (Method::Delete, "/v1/admin/users/secret-username".to_owned()),
            (Method::Post, "/v1/admin/import/accounts".to_owned()),
            (Method::Post, format!("/v1/admin/import/namespace/{ns}")),
            (Method::Get, "/v1/admin/import/report".to_owned()),
            (Method::Get, "/v1/admin/backups".to_owned()),
            (Method::Post, "/v1/admin/backups".to_owned()),
            (
                Method::Post,
                "/v1/admin/backups/20261001T030000Z/check".to_owned(),
            ),
            (
                Method::Post,
                "/v1/admin/backups/20261001T030000Z/restore".to_owned(),
            ),
            (Method::Get, "/v1/no/such/route".to_owned()),
        ];
        let mut names = std::collections::BTreeSet::new();
        for (method, path) in &requests {
            let name = route(method, path).name();
            assert!(
                name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{name}"
            );
            for secret in ["secret", "000102", "ffff", "2026"] {
                assert!(!name.contains(secret), "{name} holds part of {path}");
            }
            assert!(names.insert(name), "{name} is named twice");
        }
        assert_eq!(route(&Method::Get, "/v1/no/such/route").name(), "not_found");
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

    #[test]
    fn each_admin_route_is_opened_by_its_own_token_and_the_admin_token() {
        let tokens = AdminTokens {
            owner: Some("owner"),
            provisioning: Some("provisioning"),
            deletion: Some("deletion"),
        };
        let import = "/v1/admin/import/namespace/000102030405060708090a0b0c0d0e0f";
        let routes = [
            (route(&Method::Post, "/v1/admin/invites"), "provisioning"),
            (route(&Method::Get, "/v1/admin/users"), "provisioning"),
            (
                route(&Method::Get, "/v1/admin/users/bob/reserved"),
                "provisioning",
            ),
            (
                route(&Method::Put, "/v1/admin/users/bob/quota"),
                "provisioning",
            ),
            (
                route(&Method::Put, "/v1/admin/users/bob/disabled"),
                "deletion",
            ),
            (route(&Method::Delete, "/v1/admin/users/bob"), "deletion"),
            (route(&Method::Get, "/v1/admin/backups"), "owner"),
            (route(&Method::Post, "/v1/admin/backups"), "owner"),
            (route(&Method::Get, "/v1/admin/import/report"), "owner"),
            (route(&Method::Post, import), "owner"),
        ];
        for (route, own) in routes {
            let scope = route.admin_scope().expect("an admin route");
            for token in ["owner", "provisioning", "deletion"] {
                let allowed = token == "owner" || token == own;
                let expected = if allowed {
                    AdminAccess::Allowed
                } else {
                    AdminAccess::Refused
                };
                assert_eq!(
                    scoped_access(&tokens, scope, Some(&format!("Bearer {token}"))),
                    expected,
                    "{} with the {token} token",
                    route.name()
                );
            }
            assert_eq!(
                scoped_access(&tokens, scope, None),
                AdminAccess::Refused,
                "{}",
                route.name()
            );
        }
    }

    #[test]
    fn an_admin_route_is_off_when_no_token_that_opens_it_is_set() {
        let only_deletion = AdminTokens {
            owner: None,
            provisioning: Some(""),
            deletion: Some("deletion"),
        };
        for (scope, expected) in [
            (Scope::Owner, AdminAccess::Off),
            (Scope::Provisioning, AdminAccess::Off),
            (Scope::Deletion, AdminAccess::Allowed),
        ] {
            assert_eq!(
                scoped_access(&only_deletion, scope, Some("Bearer deletion")),
                expected,
                "{scope:?}"
            );
        }
        let none = AdminTokens::default();
        assert_eq!(
            scoped_access(&none, Scope::Deletion, Some("Bearer ")),
            AdminAccess::Off
        );
    }
}
