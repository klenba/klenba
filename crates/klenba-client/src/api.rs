//! A client for the klenba server protocol (`docs/protocol.md`).

use std::collections::BTreeMap;
use std::fmt;

use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::*;
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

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
    token: Option<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .field("signed_in", &self.token.is_some())
            .finish()
    }
}

impl Client {
    /// `base` is the server's URL, such as `https://files.example.org`.
    pub fn new(base: impl Into<String>) -> Client {
        Client {
            base: base.into().trim_end_matches('/').to_owned(),
            http: reqwest::Client::new(),
            token: None,
        }
    }

    /// The same server, signed in with a device token.
    pub fn with_token(&self, token: impl Into<String>) -> Client {
        Client {
            token: Some(token.into()),
            ..self.clone()
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let builder = self.http.request(method, format!("{}{path}", self.base));
        match &self.token {
            Some(token) => builder.bearer_auth(token),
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
        Self::json(self.request(Method::GET, &format!("/v1/invites/{code}"))).await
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
}

/// Whether a status code means the request was refused for being too big.
pub fn is_too_large(error: &ApiError) -> bool {
    error.status() == Some(StatusCode::PAYLOAD_TOO_LARGE.as_u16())
}
