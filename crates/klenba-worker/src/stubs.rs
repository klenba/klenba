//! Typed calls from the Worker to its objects: JSON over the object's `fetch`, with an
//! error answer turned back into the same [`ApiError`], so a rule's error reaches the
//! client with its code, message and status. A call the runtime could not make is an
//! internal error, logged.

use std::net::IpAddr;

use klenba_core::{ChunkId, NamespaceId, UserId};
use klenba_protocol::export::{AccountsImport, Imported, NamespaceExport, NamespaceReport};
use klenba_protocol::*;
use klenba_rules::blob::BlobName;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::namespace::RecordOutcome;
use serde::Serialize;
use serde::de::DeserializeOwned;
use worker::wasm_bindgen::JsValue;
use worker::{Env, Method, Request, RequestInit, Stub};

use crate::accounts::{AccountsCall, AccountsReport, ListedUser, QuotaInfo, Session};
use crate::routes::{CommitCall, PAGE_END, Quota, RecordCall, Recorded};
use crate::storage::PageLimits;
use crate::wire::{internal, read_answer, read_text};

/// Where objects are made: near the owner, in Oceania. A hint only applies when an object
/// is first created, so it places each object once, for good.
pub const LOCATION: &str = "oc";

/// Sends `body` (if any) to `url` on the object, and reads its answer.
async fn send<T: DeserializeOwned>(
    stub: &Stub,
    method: Method,
    url: &str,
    body: Option<&impl Serialize>,
) -> ApiResult<T> {
    let mut init = RequestInit::new();
    init.with_method(method);
    if let Some(body) = body {
        let json = serde_json::to_string(body).map_err(internal)?;
        init.with_body(Some(JsValue::from_str(&json)));
    }
    let request = Request::new_with_init(url, &init).map_err(internal)?;
    let response = stub.fetch_with_request(request).await.map_err(internal)?;
    read_answer(response).await
}

/// The Accounts object.
pub struct AccountsStub(Stub);

impl AccountsStub {
    /// The object named `name`: `accounts`, or a test instance's.
    pub fn new(env: &Env, name: &str) -> ApiResult<AccountsStub> {
        env.durable_object("ACCOUNTS")
            .and_then(|ns| ns.id_from_name(name)?.get_stub_with_location_hint(LOCATION))
            .map(AccountsStub)
            .map_err(internal)
    }

    async fn call<T: DeserializeOwned>(&self, call: &AccountsCall) -> ApiResult<T> {
        send(&self.0, Method::Post, "https://accounts/call", Some(call)).await
    }

    /// The time on this test instance's clock.
    #[cfg(feature = "conformance")]
    pub async fn test_clock(&self) -> ApiResult<i64> {
        let url = "https://accounts/__test/-/__clock";
        send(&self.0, Method::Get, url, None::<&()>).await
    }

    pub async fn ping(&self) -> ApiResult<()> {
        self.call(&AccountsCall::Ping).await
    }

    pub async fn invite_info(&self, code: String, now: i64) -> ApiResult<InviteInfo> {
        self.call(&AccountsCall::InviteInfo { code, now }).await
    }

    pub async fn signup(&self, request: SignupRequest, now: i64) -> ApiResult<DeviceSession> {
        self.call(&AccountsCall::Signup { request, now }).await
    }

    pub async fn prelogin(&self, username: String) -> ApiResult<PreloginResponse> {
        self.call(&AccountsCall::Prelogin { username }).await
    }

    pub async fn login(
        &self,
        request: LoginRequest,
        ip: IpAddr,
        now: i64,
    ) -> ApiResult<LoginResponse> {
        self.call(&AccountsCall::Login { request, ip, now }).await
    }

    pub async fn recover(
        &self,
        request: RecoverRequest,
        ip: IpAddr,
        now: i64,
    ) -> ApiResult<DeviceSession> {
        self.call(&AccountsCall::Recover { request, ip, now }).await
    }

    pub async fn recovery_bundle(
        &self,
        request: RecoverBundleRequest,
        ip: IpAddr,
        now: i64,
    ) -> ApiResult<RecoverBundleResponse> {
        self.call(&AccountsCall::RecoveryBundle { request, ip, now })
            .await
    }

    pub async fn authenticate(&self, token: String, now: i64) -> ApiResult<Session> {
        self.call(&AccountsCall::Authenticate { token, now }).await
    }

    pub async fn owned_namespaces(&self, user: UserId) -> ApiResult<Vec<NamespaceId>> {
        let ids: Vec<String> = self.call(&AccountsCall::OwnedNamespaces { user }).await?;
        ids.iter()
            .map(|id| NamespaceId::from_hex(id).ok_or_else(|| internal("a malformed namespace ID")))
            .collect()
    }

    pub async fn namespace_quota(&self, namespace: NamespaceId) -> ApiResult<Option<QuotaInfo>> {
        self.call(&AccountsCall::NamespaceQuota { namespace }).await
    }

    pub async fn account(&self, user: UserId, usage_bytes: u64) -> ApiResult<AccountResponse> {
        self.call(&AccountsCall::Account { user, usage_bytes })
            .await
    }

    pub async fn change_password(
        &self,
        user: UserId,
        request: PasswordChangeRequest,
        ip: IpAddr,
        now: i64,
    ) -> ApiResult<BundleUpdated> {
        self.call(&AccountsCall::ChangePassword {
            user,
            request,
            ip,
            now,
        })
        .await
    }

    pub async fn change_recovery_key(
        &self,
        user: UserId,
        request: RecoveryKeyChangeRequest,
        ip: IpAddr,
        now: i64,
    ) -> ApiResult<BundleUpdated> {
        self.call(&AccountsCall::ChangeRecoveryKey {
            user,
            request,
            ip,
            now,
        })
        .await
    }

    pub async fn devices(&self, user: UserId, current: DeviceId) -> ApiResult<DevicesResponse> {
        self.call(&AccountsCall::Devices { user, current }).await
    }

    pub async fn revoke_device(&self, user: UserId, device: DeviceId) -> ApiResult<()> {
        self.call(&AccountsCall::RevokeDevice { user, device })
            .await
    }

    pub async fn admin_invite(
        &self,
        username: String,
        quota_bytes: Option<u64>,
        now: i64,
    ) -> ApiResult<AdminInviteResponse> {
        self.call(&AccountsCall::AdminInvite {
            username,
            quota_bytes,
            now,
        })
        .await
    }

    pub async fn admin_users(&self) -> ApiResult<Vec<ListedUser>> {
        self.call(&AccountsCall::AdminUsers).await
    }

    pub async fn admin_reserved(&self, username: String, now: i64) -> ApiResult<bool> {
        self.call(&AccountsCall::AdminReserved { username, now })
            .await
    }

    pub async fn admin_set_disabled(&self, username: String, disabled: bool) -> ApiResult<()> {
        self.call(&AccountsCall::AdminSetDisabled { username, disabled })
            .await
    }

    /// The namespaces of a user who may be deleted; an error if they may not.
    pub async fn admin_deletable(&self, username: String) -> ApiResult<Vec<NamespaceId>> {
        let ids: Vec<String> = self
            .call(&AccountsCall::AdminDeletable { username })
            .await?;
        ids.iter()
            .map(|id| NamespaceId::from_hex(id).ok_or_else(|| internal("a malformed namespace ID")))
            .collect()
    }

    pub async fn admin_delete_records(&self, username: String) -> ApiResult<()> {
        self.call(&AccountsCall::AdminDeleteRecords { username })
            .await
    }

    pub async fn admin_set_quota(
        &self,
        username: String,
        quota_bytes: Option<u64>,
    ) -> ApiResult<()> {
        self.call(&AccountsCall::AdminSetQuota {
            username,
            quota_bytes,
        })
        .await
    }

    /// Imports the accounts, or with `dry_run` says whether it would.
    pub async fn import_accounts(
        &self,
        import: AccountsImport,
        dry_run: bool,
    ) -> ApiResult<Imported> {
        self.call(&AccountsCall::ImportAccounts { import, dry_run })
            .await
    }

    pub async fn import_report(&self) -> ApiResult<AccountsReport> {
        self.call(&AccountsCall::ImportReport).await
    }

    /// Everything the accounts hold, and the server secret, as of one moment.
    pub async fn export(&self) -> ApiResult<AccountsImport> {
        self.call(&AccountsCall::Export).await
    }
}

/// A namespace's object.
pub struct NamespaceStub {
    stub: Stub,
    /// `https://ns/ns/<id>`: the object reads the namespace from the path.
    base: String,
}

impl NamespaceStub {
    pub fn new(env: &Env, id: NamespaceId) -> ApiResult<NamespaceStub> {
        let hex = id.to_hex();
        let stub = env
            .durable_object("NAMESPACE")
            .and_then(|ns| ns.id_from_name(&hex)?.get_stub_with_location_hint(LOCATION))
            .map_err(internal)?;
        Ok(NamespaceStub {
            stub,
            base: format!("https://ns/ns/{hex}"),
        })
    }

    async fn get<T: DeserializeOwned>(&self, call: &str) -> ApiResult<T> {
        let url = format!("{}/{call}", self.base);
        send(&self.stub, Method::Get, &url, None::<&()>).await
    }

    async fn post<T: DeserializeOwned>(&self, call: &str, body: &impl Serialize) -> ApiResult<T> {
        let url = format!("{}/{call}", self.base);
        send(&self.stub, Method::Post, &url, Some(body)).await
    }

    pub async fn commit(
        &self,
        device: DeviceId,
        now: i64,
        ops: Vec<Op>,
    ) -> ApiResult<CommitResponse> {
        self.post("commit", &CommitCall { device, now, ops }).await
    }

    pub async fn changes(&self, since: u64, limit: Option<u32>) -> ApiResult<ChangesResponse> {
        self.get(&feed("changes", since, limit)).await
    }

    pub async fn revisions(&self, since: u64, limit: Option<u32>) -> ApiResult<RevisionsResponse> {
        self.get(&feed("revisions", since, limit)).await
    }

    pub async fn missing(&self, ids: Vec<ChunkId>) -> ApiResult<MissingChunksResponse> {
        self.post("missing", &MissingChunksRequest { ids }).await
    }

    /// The name a stored chunk's bytes are under: 404 if it is not stored.
    pub async fn chunk_name(&self, id: ChunkId) -> ApiResult<BlobName> {
        let name: Option<String> = self.get(&format!("chunk/{}", id.to_hex())).await?;
        Ok(BlobName::from_db(name))
    }

    /// Records a chunk whose bytes are stored under `name`, against `quota` if any.
    pub async fn record(
        &self,
        id: ChunkId,
        size: u64,
        name: &BlobName,
        now: i64,
        quota: Option<Quota>,
    ) -> ApiResult<RecordOutcome> {
        let call = RecordCall {
            id,
            size,
            name: name.as_db().map(str::to_owned),
            now,
            quota,
        };
        let Recorded { outcome } = self.post("record", &call).await?;
        match outcome.as_str() {
            "recorded" => Ok(RecordOutcome::Recorded),
            "already_stored" => Ok(RecordOutcome::AlreadyStored),
            "over_quota" => Ok(RecordOutcome::OverQuota),
            other => Err(internal(format!("an unknown record outcome: {other}"))),
        }
    }

    pub async fn usage(&self) -> ApiResult<u64> {
        self.get("usage").await
    }

    pub async fn seq(&self) -> ApiResult<u64> {
        self.get("seq").await
    }

    /// Imports the namespace's rows, or with `dry_run` says whether it would.
    pub async fn import(&self, export: &NamespaceExport, dry_run: bool) -> ApiResult<Imported> {
        let call = if dry_run { "import_dry_run" } else { "import" };
        self.post(call, export).await
    }

    pub async fn report(&self) -> ApiResult<NamespaceReport> {
        self.get("report").await
    }

    /// Begins a backup's copy of the namespace: what the copy holds, as of now.
    pub async fn backup_start(&self) -> ApiResult<NamespaceReport> {
        self.get("backup_start").await
    }

    /// The backup's page after `after`, up to `upto`, as the object's JSON, unread, and
    /// the sequence value it ends at.
    pub async fn backup_page(
        &self,
        after: u64,
        upto: u64,
        limits: PageLimits,
    ) -> ApiResult<(String, u64)> {
        let url = format!(
            "{}/backup_page?after={after}&upto={upto}&revisions={}&refs={}",
            self.base, limits.revisions, limits.chunk_refs
        );
        let response = self.stub.fetch_with_str(&url).await.map_err(internal)?;
        let end = response.headers().get(PAGE_END).ok().flatten();
        let text = read_text(response).await?;
        let end = end
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| internal("a backup page came without its end"))?;
        Ok((text, end))
    }

    /// What restoring a backup that holds `backup` of the namespace would do.
    pub async fn restore_status(&self, backup: &NamespaceReport) -> ApiResult<Imported> {
        self.post("restore_status", backup).await
    }

    /// Writes a backup's page, as the JSON `backup_page` answered, into the namespace.
    pub async fn restore_page(&self, page: &str) -> ApiResult<()> {
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_body(Some(JsValue::from_str(page)));
        let url = format!("{}/restore_page", self.base);
        let request = Request::new_with_init(&url, &init).map_err(internal)?;
        let response = self
            .stub
            .fetch_with_request(request)
            .await
            .map_err(internal)?;
        read_answer(response).await
    }

    /// Removes everything the namespace holds: the chunk bytes, then the records.
    pub async fn purge(&self) -> ApiResult<()> {
        self.post("purge", &()).await
    }

    /// Finishes restoring the namespace, once every page is written.
    pub async fn restore_finish(&self, backup: &NamespaceReport) -> ApiResult<()> {
        self.post("restore_finish", backup).await
    }
}

fn feed(call: &str, since: u64, limit: Option<u32>) -> String {
    match limit {
        Some(limit) => format!("{call}?since={since}&limit={limit}"),
        None => format!("{call}?since={since}"),
    }
}

/// A namespace ID the front door could not read is simply not found.
pub fn namespace_id(text: &str) -> ApiResult<NamespaceId> {
    NamespaceId::from_hex(text).ok_or_else(ApiError::not_found)
}
