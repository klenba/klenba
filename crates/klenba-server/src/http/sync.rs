//! Chunk and sync endpoints.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::*;
use serde::Deserialize;

use super::accounts::AuthDevice;
use super::{ApiBytes, ApiJson, ApiQuery, AppState};
use crate::error::{ApiError, ApiResult};
use crate::{chunks, sync};

fn namespace(text: &str) -> ApiResult<NamespaceId> {
    NamespaceId::from_hex(text).ok_or_else(ApiError::not_found)
}

fn chunk(text: &str) -> ApiResult<ChunkId> {
    ChunkId::from_hex(text).ok_or_else(ApiError::not_found)
}

/// The namespace named in the path, once it is known to be mounted for the user.
fn mounted(auth: &AuthDevice, text: &str) -> ApiResult<NamespaceId> {
    let ns = namespace(text)?;
    auth.check_mounted(ns)?;
    Ok(ns)
}

pub async fn missing(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiJson(request): ApiJson<MissingChunksRequest>,
) -> ApiResult<Json<MissingChunksResponse>> {
    let ns = mounted(&auth, &ns)?;
    let missing = state.namespace(ns).missing(&request.ids).await?;
    Ok(Json(MissingChunksResponse { missing }))
}

pub async fn upload(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path((ns, id)): Path<(String, String)>,
    ApiBytes(body): ApiBytes,
) -> ApiResult<StatusCode> {
    let ns = mounted(&auth, &ns)?;
    chunks::upload(&state, ns, chunk(&id)?, body, state.clock.now()).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn download(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path((ns, id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    let ns = mounted(&auth, &ns)?;
    let bytes = chunks::download(&state, ns, chunk(&id)?).await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

#[derive(Deserialize)]
pub struct ChangesQuery {
    #[serde(default)]
    since: u64,
    limit: Option<u32>,
}

pub async fn changes(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiQuery(query): ApiQuery<ChangesQuery>,
) -> ApiResult<Json<ChangesResponse>> {
    let ns = mounted(&auth, &ns)?;
    state
        .namespace(ns)
        .changes(query.since, query.limit)
        .await
        .map(Json)
}

pub async fn revisions(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiQuery(query): ApiQuery<ChangesQuery>,
) -> ApiResult<Json<RevisionsResponse>> {
    let ns = mounted(&auth, &ns)?;
    state
        .namespace(ns)
        .revisions(query.since, query.limit)
        .await
        .map(Json)
}

pub async fn commit(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiJson(request): ApiJson<CommitRequest>,
) -> ApiResult<Json<CommitResponse>> {
    let ns = mounted(&auth, &ns)?;
    let results = state
        .namespace(ns)
        .commit(auth.device.id, &request.ops, state.clock.now())
        .await?;
    Ok(Json(CommitResponse { results }))
}

pub async fn wait(
    State(state): State<AppState>,
    auth: AuthDevice,
    ApiJson(request): ApiJson<WaitRequest>,
) -> ApiResult<Json<WaitResponse>> {
    for ns in request.cursors.keys() {
        auth.check_mounted(*ns)?;
    }
    let changed = sync::wait(&state, &request.cursors, request.timeout_s).await?;
    Ok(Json(WaitResponse { changed }))
}
