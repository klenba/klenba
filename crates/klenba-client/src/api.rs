//! A client for the klenba server protocol (`docs/protocol.md`).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::export::{
    AccountsImport, BackupCheck, ImportReport, Imported, NamespaceExport, Restored,
};
use klenba_protocol::limits::WAIT_MAX_SECS;
use klenba_protocol::*;
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

/// Why a request failed.
#[derive(Debug)]
pub enum ApiError {
    /// The server answered with an error status.
    Status {
        status: u16,
        /// The JSON error body, when there was one.
        body: Option<ErrorBody>,
        /// Seconds to wait, for 429.
        retry_after: Option<u64>,
    },
    /// The request never got a response.
    Transport(reqwest::Error),
    /// The response was not what the protocol says.
    Decode(String),
    /// A plain-HTTP server address other than localhost.
    InsecureUrl(String),
    /// Not an address at all.
    InvalidUrl(String),
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            ApiError::Status { body: Some(b), .. } => Some(b.error),
            _ => None,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Status {
                status,
                body: Some(b),
                ..
            } => {
                write!(f, "server returned {status}: {}", b.message)
            }
            ApiError::Status { status, .. } => write!(f, "server returned {status}"),
            ApiError::Transport(e) => write!(f, "request failed: {e}"),
            ApiError::Decode(e) => write!(f, "unexpected response: {e}"),
            ApiError::InsecureUrl(url) => write!(f, "{url} is not HTTPS"),
            ApiError::InvalidUrl(url) => write!(f, "{url} is not a server address"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        ApiError::Transport(e)
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// One server, optionally signed in as one device.
#[derive(Clone)]
pub struct Client {
    base: String,
    http: reqwest::Client,
    /// The device token, wiped from memory when the last copy goes.
    token: Option<Zeroizing<String>>,
}

/// How long connecting to the server may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the server may go without sending anything before a request is given up: well
/// past the longest wait for changes, and long enough for a slow upload of a large chunk,
/// but not forever, so a connection that died quietly fails rather than hangs.
const READ_TIMEOUT: Duration = Duration::from_secs(WAIT_MAX_SECS + 210);

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .field("signed_in", &self.token.is_some())
            .finish()
    }
}

impl Client {
    /// `base` is the server's URL, such as `https://files.example.org`. It must be HTTPS,
    /// except to this computer (`localhost`, `127.0.0.1`, `::1`), so device tokens and
    /// auth keys never cross a network in the clear.
    pub fn new(base: impl Into<String>) -> ApiResult<Client> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()?;
        Client::with_http(base, http)
    }

    /// A client sending its requests through `http`: for tests, whose server may want
    /// headers of its own on every request.
    pub fn with_http(base: impl Into<String>, http: reqwest::Client) -> ApiResult<Client> {
        let base = base.into().trim_end_matches('/').to_owned();
        check_url(&base)?;
        Ok(Client {
            base,
            http,
            token: None,
        })
    }

    /// The server's address.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The same server, signed in with a device token.
    pub fn with_token(&self, token: impl Into<String>) -> Client {
        Client {
            token: Some(Zeroizing::new(token.into())),
            ..self.clone()
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let builder = self.http.request(method, format!("{}{path}", self.base));
        match &self.token {
            Some(token) => builder.bearer_auth(token.as_str()),
            None => builder,
        }
    }

    async fn check(response: Response) -> ApiResult<Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let body = response.json::<ErrorBody>().await.ok();
        Err(ApiError::Status {
            status: status.as_u16(),
            body,
            retry_after,
        })
    }

    async fn json<T: DeserializeOwned>(builder: RequestBuilder) -> ApiResult<T> {
        let response = Self::check(builder.send().await?).await?;
        response
            .json::<T>()
            .await
            .map_err(|e| ApiError::Decode(e.to_string()))
    }

    async fn empty(builder: RequestBuilder) -> ApiResult<()> {
        Self::check(builder.send().await?).await.map(|_| ())
    }

    fn post<B: Serialize>(&self, path: &str, body: &B) -> RequestBuilder {
        self.request(Method::POST, path).json(body)
    }

    fn ns_path(namespace: NamespaceId, rest: &str) -> String {
        format!("/v1/namespaces/{namespace}{rest}")
    }

    pub async fn health(&self) -> ApiResult<HealthResponse> {
        Self::json(self.request(Method::GET, "/v1/health")).await
    }

    pub async fn invite(&self, code: &str) -> ApiResult<InviteInfo> {
        let path = format!("/v1/invites/{}", segment(code));
        Self::json(self.request(Method::GET, &path)).await
    }

    pub async fn signup(&self, request: &SignupRequest) -> ApiResult<DeviceSession> {
        Self::json(self.post("/v1/signup", request)).await
    }

    pub async fn prelogin(&self, username: &str) -> ApiResult<PreloginResponse> {
        let body = PreloginRequest {
            username: username.to_owned(),
        };
        Self::json(self.post("/v1/prelogin", &body)).await
    }

    pub async fn login(&self, request: &LoginRequest) -> ApiResult<LoginResponse> {
        Self::json(self.post("/v1/login", request)).await
    }

    pub async fn recover(&self, request: &RecoverRequest) -> ApiResult<DeviceSession> {
        Self::json(self.post("/v1/recover", request)).await
    }

    pub async fn recovery_bundle(
        &self,
        request: &RecoverBundleRequest,
    ) -> ApiResult<RecoverBundleResponse> {
        Self::json(self.post("/v1/recover/bundle", request)).await
    }

    pub async fn account(&self) -> ApiResult<AccountResponse> {
        Self::json(self.request(Method::GET, "/v1/account")).await
    }

    pub async fn change_password(
        &self,
        request: &PasswordChangeRequest,
    ) -> ApiResult<BundleUpdated> {
        Self::json(
            self.request(Method::PUT, "/v1/account/password")
                .json(request),
        )
        .await
    }

    pub async fn change_recovery_key(
        &self,
        request: &RecoveryKeyChangeRequest,
    ) -> ApiResult<BundleUpdated> {
        Self::json(
            self.request(Method::PUT, "/v1/account/recovery-key")
                .json(request),
        )
        .await
    }

    pub async fn devices(&self) -> ApiResult<DevicesResponse> {
        Self::json(self.request(Method::GET, "/v1/devices")).await
    }

    pub async fn revoke_device(&self, device: DeviceId) -> ApiResult<()> {
        Self::empty(self.request(Method::DELETE, &format!("/v1/devices/{device}"))).await
    }

    pub async fn missing_chunks(
        &self,
        namespace: NamespaceId,
        ids: &[ChunkId],
    ) -> ApiResult<Vec<ChunkId>> {
        let body = MissingChunksRequest { ids: ids.to_vec() };
        let path = Self::ns_path(namespace, "/chunks/missing");
        Self::json::<MissingChunksResponse>(self.post(&path, &body))
            .await
            .map(|r| r.missing)
    }

    pub async fn upload_chunk(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        envelope: Vec<u8>,
    ) -> ApiResult<()> {
        let path = Self::ns_path(namespace, &format!("/chunks/{id}"));
        let builder = self
            .request(Method::PUT, &path)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(envelope);
        Self::empty(builder).await
    }

    pub async fn download_chunk(&self, namespace: NamespaceId, id: ChunkId) -> ApiResult<Vec<u8>> {
        let path = Self::ns_path(namespace, &format!("/chunks/{id}"));
        let response = Self::check(self.request(Method::GET, &path).send().await?).await?;
        Ok(response.bytes().await?.to_vec())
    }

    pub async fn changes(
        &self,
        namespace: NamespaceId,
        since: u64,
        limit: Option<u32>,
    ) -> ApiResult<ChangesResponse> {
        let mut path = Self::ns_path(namespace, &format!("/changes?since={since}"));
        if let Some(limit) = limit {
            path.push_str(&format!("&limit={limit}"));
        }
        Self::json(self.request(Method::GET, &path)).await
    }

    pub async fn revisions(
        &self,
        namespace: NamespaceId,
        since: u64,
        limit: Option<u32>,
    ) -> ApiResult<RevisionsResponse> {
        let mut path = Self::ns_path(namespace, &format!("/revisions?since={since}"));
        if let Some(limit) = limit {
            path.push_str(&format!("&limit={limit}"));
        }
        Self::json(self.request(Method::GET, &path)).await
    }

    pub async fn commit(&self, namespace: NamespaceId, ops: Vec<Op>) -> ApiResult<Vec<OpResult>> {
        let path = Self::ns_path(namespace, "/commit");
        Self::json::<CommitResponse>(self.post(&path, &CommitRequest { ops }))
            .await
            .map(|r| r.results)
    }

    pub async fn wait(
        &self,
        cursors: BTreeMap<NamespaceId, u64>,
        timeout_s: Option<u64>,
    ) -> ApiResult<Vec<NamespaceId>> {
        let body = WaitRequest { cursors, timeout_s };
        Self::json::<WaitResponse>(self.post("/v1/wait", &body))
            .await
            .map(|r| r.changed)
    }

    // ---- Admin: signed in with the server's admin token, not a device token ----------

    pub async fn admin_invite(&self, username: &str) -> ApiResult<AdminInviteResponse> {
        let body = AdminInviteRequest {
            username: username.to_owned(),
            quota_bytes: None,
        };
        Self::json(self.post("/v1/admin/invites", &body)).await
    }

    pub async fn admin_users(&self) -> ApiResult<Vec<AdminUser>> {
        Self::json::<AdminUsersResponse>(self.request(Method::GET, "/v1/admin/users"))
            .await
            .map(|r| r.users)
    }

    pub async fn admin_set_disabled(&self, username: &str, disabled: bool) -> ApiResult<()> {
        let path = format!("/v1/admin/users/{}/disabled", segment(username));
        let body = AdminDisabledRequest { disabled };
        Self::empty(self.request(Method::PUT, &path).json(&body)).await
    }

    /// Deletes a disabled user, their devices and all they stored.
    pub async fn admin_delete_user(&self, username: &str) -> ApiResult<()> {
        let path = format!("/v1/admin/users/{}", segment(username));
        Self::empty(self.request(Method::DELETE, &path)).await
    }

    /// None: unlimited.
    pub async fn admin_set_quota(&self, username: &str, quota_bytes: Option<u64>) -> ApiResult<()> {
        let path = format!("/v1/admin/users/{}/quota", segment(username));
        let body = AdminQuotaRequest { quota_bytes };
        Self::empty(self.request(Method::PUT, &path).json(&body)).await
    }

    /// A home server's accounts and secret, into the Worker's Accounts object.
    pub async fn import_accounts(&self, import: &AccountsImport) -> ApiResult<Imported> {
        Self::json(self.post("/v1/admin/import/accounts", import)).await
    }

    /// One of a home server's namespaces, into its object on the Worker.
    pub async fn import_namespace(&self, rows: &NamespaceExport) -> ApiResult<Imported> {
        let path = format!("/v1/admin/import/namespace/{}", rows.id);
        Self::json(self.post(&path, rows)).await
    }

    /// What the Worker holds, to compare with the file.
    pub async fn import_report(&self) -> ApiResult<ImportReport> {
        Self::json(self.request(Method::GET, "/v1/admin/import/report")).await
    }

    /// Takes a backup at once, and answers its name.
    pub async fn admin_backup(&self) -> ApiResult<String> {
        Self::json::<AdminBackupResponse>(self.request(Method::POST, "/v1/admin/backups"))
            .await
            .map(|r| r.name)
    }

    /// The server's backups, newest first.
    pub async fn admin_backups(&self) -> ApiResult<Vec<AdminBackup>> {
        Self::json::<AdminBackupsResponse>(self.request(Method::GET, "/v1/admin/backups"))
            .await
            .map(|r| r.backups)
    }

    /// Opens the backup called `name` on the server, changing nothing.
    pub async fn admin_check_backup(&self, name: &str) -> ApiResult<BackupCheck> {
        let path = format!("/v1/admin/backups/{}/check", segment(name));
        Self::json(self.request(Method::POST, &path)).await
    }

    /// Restores the backup called `name` into the server, which must be empty.
    pub async fn admin_restore_backup(&self, name: &str) -> ApiResult<Restored> {
        let path = format!("/v1/admin/backups/{}/restore", segment(name));
        Self::json(self.request(Method::POST, &path)).await
    }
}

/// Refuses anything but HTTPS, except plain HTTP to this computer.
/// `value` as one segment of a URL's path: every byte but letters, digits and `-._~`
/// percent-encoded, so a `/`, `?` or `#` in it cannot change the route.
pub fn segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn check_url(url: &str) -> ApiResult<()> {
    let parsed = reqwest::Url::parse(url).map_err(|_| ApiError::InvalidUrl(url.to_owned()))?;
    let local = matches!(
        parsed.host(),
        Some(url::Host::Domain("localhost"))
            | Some(url::Host::Ipv4(std::net::Ipv4Addr::LOCALHOST))
            | Some(url::Host::Ipv6(std::net::Ipv6Addr::LOCALHOST))
    );
    match parsed.scheme() {
        "https" if parsed.host().is_some() => Ok(()),
        "http" if local => Ok(()),
        "http" => Err(ApiError::InsecureUrl(url.to_owned())),
        _ => Err(ApiError::InvalidUrl(url.to_owned())),
    }
}

/// Whether a status code means the request was refused for being too big.
pub fn is_too_large(error: &ApiError) -> bool {
    error.status() == Some(StatusCode::PAYLOAD_TOO_LARGE.as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segments_cannot_change_the_route() {
        assert_eq!(segment("bob.smith-1_~"), "bob.smith-1_~");
        assert_eq!(segment("a/b?c#d e%"), "a%2Fb%3Fc%23d%20e%25");
        assert_eq!(segment("../x"), "..%2Fx");
        assert_eq!(segment("ü"), "%C3%BC");
    }

    #[test]
    fn only_https_or_this_computer() {
        for ok in [
            "https://files.example.org",
            "https://files.example.org:8443/",
            "http://localhost:8080",
            "http://127.0.0.1:3000",
            "http://[::1]:3000",
        ] {
            assert!(Client::new(ok).is_ok(), "{ok}");
        }
        for insecure in [
            "http://files.example.org",
            "http://192.168.1.10:8080",
            "http://localhost.evil.com",
        ] {
            assert!(
                matches!(Client::new(insecure), Err(ApiError::InsecureUrl(_))),
                "{insecure}"
            );
        }
        for invalid in ["files.example.org", "ftp://files.example.org", "https://"] {
            assert!(
                matches!(Client::new(invalid), Err(ApiError::InvalidUrl(_))),
                "{invalid}"
            );
        }
    }
}
