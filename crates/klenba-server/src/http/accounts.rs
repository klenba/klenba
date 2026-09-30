//! Account and device endpoints.

use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use klenba_core::NamespaceId;
use klenba_protocol::*;

use super::{ApiJson, AppState, ClientIp};
use crate::accounts;
use crate::error::{ApiError, ApiResult};
use crate::store::{DeviceRow, UserRow};

/// The signed-in device making the request.
pub struct AuthDevice {
    pub user: UserRow,
    pub device: DeviceRow,
    /// The namespaces mounted for the user.
    pub mounts: Vec<NamespaceId>,
}

impl AuthDevice {
    /// 403 unless `namespace` is mounted for the user. Mounts are only ever added, so one
    /// mounted when the request began still is when it ends.
    pub fn check_mounted(&self, namespace: NamespaceId) -> ApiResult<()> {
        if self.mounts.contains(&namespace) {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "that namespace is not mounted for this user",
            ))
        }
    }
}

impl FromRequestParts<AppState> for AuthDevice {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(ApiError::unauthenticated)?;
        let signed_in = accounts::authenticate(&state.store, token, state.clock.now()).await?;
        Ok(AuthDevice {
            user: signed_in.user,
            device: signed_in.device,
            mounts: signed_in.mounts,
        })
    }
}

pub async fn invite(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> ApiResult<Json<InviteInfo>> {
    accounts::invite_info(&state.store, &code, state.clock.now())
        .await
        .map(Json)
}

pub async fn signup(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SignupRequest>,
) -> ApiResult<Json<DeviceSession>> {
    accounts::signup(&state.store, &request, state.clock.now())
        .await
        .map(Json)
}

pub async fn prelogin(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<PreloginRequest>,
) -> ApiResult<Json<PreloginResponse>> {
    accounts::prelogin(&state.store, &state.secret, &request.username)
        .await
        .map(Json)
}

pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<LoginRequest>,
) -> ApiResult<Json<LoginResponse>> {
    accounts::login(
        &state.store,
        &state.throttle,
        ip,
        &request,
        state.clock.now(),
    )
    .await
    .map(Json)
}

pub async fn recover(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<RecoverRequest>,
) -> ApiResult<Json<DeviceSession>> {
    accounts::recover(
        &state.store,
        &state.throttle,
        ip,
        &request,
        state.clock.now(),
    )
    .await
    .map(Json)
}

pub async fn recovery_bundle(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<RecoverBundleRequest>,
) -> ApiResult<Json<RecoverBundleResponse>> {
    accounts::recovery_bundle(
        &state.store,
        &state.throttle,
        ip,
        &request,
        state.clock.now(),
    )
    .await
    .map(Json)
}

pub async fn account(
    State(state): State<AppState>,
    auth: AuthDevice,
) -> ApiResult<Json<AccountResponse>> {
    let mut usage_bytes = 0;
    for ns in accounts::owned_namespaces(&state.store, auth.user.id).await? {
        usage_bytes += state.namespace(ns).usage().await?;
    }
    accounts::account(&state.store, &auth.user, usage_bytes)
        .await
        .map(Json)
}

pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: AuthDevice,
    ApiJson(request): ApiJson<PasswordChangeRequest>,
) -> ApiResult<Json<BundleUpdated>> {
    accounts::change_password(
        &state.store,
        &state.throttle,
        ip,
        &auth.user,
        &request,
        state.clock.now(),
    )
    .await
    .map(Json)
}

pub async fn change_recovery_key(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: AuthDevice,
    ApiJson(request): ApiJson<RecoveryKeyChangeRequest>,
) -> ApiResult<Json<BundleUpdated>> {
    accounts::change_recovery_key(
        &state.store,
        &state.throttle,
        ip,
        &auth.user,
        &request,
        state.clock.now(),
    )
    .await
    .map(Json)
}

pub async fn devices(
    State(state): State<AppState>,
    auth: AuthDevice,
) -> ApiResult<Json<DevicesResponse>> {
    accounts::devices(&state.store, &auth.user, auth.device.id)
        .await
        .map(Json)
}

pub async fn revoke_device(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(device): Path<String>,
) -> ApiResult<StatusCode> {
    let device = DeviceId::from_hex(&device).ok_or_else(ApiError::not_found)?;
    accounts::revoke_device(&state.store, &auth.user, device).await?;
    Ok(StatusCode::NO_CONTENT)
}
