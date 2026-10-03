//! The HTTP API: routes, shared state, and extractors that turn every rejection into a
//! JSON error.

pub mod accounts;
pub mod sync;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, FromRequestParts, Query, Request, State,
};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use klenba_protocol::limits::{MAX_CHUNK_BODY, MAX_JSON_BODY};
use klenba_protocol::{ErrorCode, HealthResponse};
use serde::de::DeserializeOwned;
use tower_http::trace::TraceLayer;

use crate::backup::Backups;
use crate::blob::Blobs;
use crate::clock::Clock;
use crate::error::{ApiError, ApiResult};
use crate::notify::LocalNotifier;
use crate::store::{AccountStore, AccountTx, SqliteStore};

/// Everything a request handler can reach. Handlers sign the device in through the
/// accounts, check the namespace is mounted, then call the namespace
/// ([`AppState::namespace`]); the rules underneath are generic over the storage traits,
/// and this wires in the concrete backends.
#[derive(Clone)]
pub struct AppState {
    pub store: SqliteStore,
    pub blobs: Blobs,
    pub notifier: LocalNotifier,
    pub clock: Clock,
    pub secret: Arc<[u8; 32]>,
    pub trusted_proxies: Arc<Vec<IpAddr>>,
    /// Where backups go, when the server has a backup key.
    pub backups: Option<Backups>,
    /// True once the server is stopping, so the `wait`s in flight answer at once.
    pub stopping: Arc<tokio::sync::watch::Sender<bool>>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/invites/{code}", get(accounts::invite))
        .route("/v1/signup", post(accounts::signup))
        .route("/v1/prelogin", post(accounts::prelogin))
        .route("/v1/login", post(accounts::login))
        .route("/v1/recover", post(accounts::recover))
        .route("/v1/recover/bundle", post(accounts::recovery_bundle))
        .route("/v1/account", get(accounts::account))
        .route("/v1/account/password", put(accounts::change_password))
        .route(
            "/v1/account/recovery-key",
            put(accounts::change_recovery_key),
        )
        .route("/v1/devices", get(accounts::devices))
        .route("/v1/devices/{device}", delete(accounts::revoke_device))
        .route("/v1/namespaces/{ns}/chunks/missing", post(sync::missing))
        .route(
            "/v1/namespaces/{ns}/chunks/{id}",
            put(sync::upload)
                .layer(DefaultBodyLimit::max(MAX_CHUNK_BODY))
                .get(sync::download),
        )
        .route("/v1/namespaces/{ns}/changes", get(sync::changes))
        .route("/v1/namespaces/{ns}/revisions", get(sync::revisions))
        .route("/v1/namespaces/{ns}/commit", post(sync::commit))
        .route("/v1/wait", post(sync::wait))
        .fallback(|| async { ApiError::not_found() })
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> ApiResult<Json<HealthResponse>> {
    state.store.read_accounts().await?.ping().await?;
    Ok(Json(HealthResponse {
        status: "ok".into(),
        version: None,
    }))
}

fn rejection(status: StatusCode, text: String) -> ApiError {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::new(ErrorCode::TooLarge, text)
    } else {
        ApiError::malformed(text)
    }
}

/// A JSON body whose rejections are JSON errors (400, or 413 when too large).
pub struct ApiJson<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(ApiJson(value)),
            Err(e @ JsonRejection::BytesRejection(_)) => Err(rejection(e.status(), e.body_text())),
            Err(e) => Err(ApiError::malformed(e.body_text())),
        }
    }
}

/// A query string whose rejections are JSON errors (400).
pub struct ApiQuery<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| ApiQuery(value))
            .map_err(|e| ApiError::malformed(e.body_text()))
    }
}

/// A raw body whose rejections are JSON errors.
pub struct ApiBytes(pub Bytes);

impl<S: Send + Sync> FromRequest<S> for ApiBytes {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        Bytes::from_request(req, state)
            .await
            .map(ApiBytes)
            .map_err(|e: BytesRejection| rejection(e.status(), e.body_text()))
    }
}

/// The client's address: the connection's, or from `X-Forwarded-For` when the
/// connection comes from a trusted proxy.
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip())
            .ok_or_else(ApiError::internal)?;
        let forwarded = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect::<Vec<_>>()
            .join(",");
        Ok(ClientIp(client_ip(
            peer,
            &forwarded,
            &state.trusted_proxies,
        )))
    }
}

/// Walks `X-Forwarded-For` from the right while each hop is a trusted proxy, and returns
/// the first address a trusted proxy vouched for. An untrusted peer's header is ignored.
pub fn client_ip(peer: IpAddr, forwarded_for: &str, trusted: &[IpAddr]) -> IpAddr {
    if !trusted.contains(&peer) {
        return peer;
    }
    let mut client = peer;
    for hop in forwarded_for
        .rsplit(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        match hop.parse::<IpAddr>() {
            Ok(ip) => {
                client = ip;
                if !trusted.contains(&ip) {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    client
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_is_only_believed_from_trusted_proxies() {
        let proxy: IpAddr = "10.0.0.1".parse().unwrap();
        let client: IpAddr = "203.0.113.5".parse().unwrap();
        let forged: IpAddr = "198.51.100.9".parse().unwrap();
        // Untrusted peer: header ignored.
        assert_eq!(client_ip(client, "198.51.100.9", &[proxy]), client);
        // Trusted proxy: the address it appended.
        assert_eq!(
            client_ip(proxy, "198.51.100.9, 203.0.113.5", &[proxy]),
            client
        );
        // A client-supplied entry before the proxy's own is not believed.
        assert_ne!(
            client_ip(proxy, "198.51.100.9, 203.0.113.5", &[proxy]),
            forged
        );
        // No header: the proxy itself.
        assert_eq!(client_ip(proxy, "", &[proxy]), proxy);
    }
}
