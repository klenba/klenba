//! Chunk and sync endpoints.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use klenba_core::{ChunkId, NamespaceId};
use klenba_protocol::*;
use serde::Deserialize;

use super::accounts::AuthDevice;
use super::{ApiBytes, ApiJson, AppState};
use crate::error::{ApiError, ApiResult};
use crate::{chunks, sync};

fn namespace(text: &str) -> ApiResult<NamespaceId> {
    NamespaceId::from_hex(text).ok_or_else(ApiError::not_found)
}

fn chunk(text: &str) -> ApiResult<ChunkId> {
    ChunkId::from_hex(text).ok_or_else(ApiError::not_found)
}

pub async fn missing(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiJson(request): ApiJson<MissingChunksRequest>,
) -> ApiResult<Json<MissingChunksResponse>> {
    let missing = chunks::missing(&state.store, &auth.user, namespace(&ns)?, &request.ids).await?;
    Ok(Json(MissingChunksResponse { missing }))
}

pub async fn upload(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path((ns, id)): Path<(String, String)>,
    ApiBytes(body): ApiBytes,
) -> ApiResult<StatusCode> {
    let now = state.clock.now();
    chunks::upload(
        &state.store,
        &state.blobs,
        &auth.user,
        namespace(&ns)?,
        chunk(&id)?,
        body.to_vec(),
        now,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn download(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path((ns, id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    let bytes = chunks::download(
        &state.store,
        &state.blobs,
        &auth.user,
        namespace(&ns)?,
        chunk(&id)?,
    )
    .await?;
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
    Query(query): Query<ChangesQuery>,
) -> ApiResult<Json<ChangesResponse>> {
    sync::changes(
        &state.store,
        &auth.user,
        namespace(&ns)?,
        query.since,
        query.limit,
    )
    .await
    .map(Json)
}

pub async fn revisions(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    Query(query): Query<ChangesQuery>,
) -> ApiResult<Json<RevisionsResponse>> {
    sync::revisions(
        &state.store,
        &auth.user,
        namespace(&ns)?,
        query.since,
        query.limit,
    )
    .await
    .map(Json)
}

pub async fn commit(
    State(state): State<AppState>,
    auth: AuthDevice,
    Path(ns): Path<String>,
    ApiJson(request): ApiJson<CommitRequest>,
) -> ApiResult<Json<CommitResponse>> {
    let results = sync::commit(
        &state.store,
        &state.notifier,
        &auth.user,
        auth.device.id,
        namespace(&ns)?,
        &request.ops,
        state.clock.now(),
    )
    .await?;
    Ok(Json(CommitResponse { results }))
}

pub async fn wait(
    State(state): State<AppState>,
    auth: AuthDevice,
    ApiJson(request): ApiJson<WaitRequest>,
) -> ApiResult<Json<WaitResponse>> {
    let changed = sync::wait(
        &state.store,
        &state.notifier,
        &auth.user,
        &request.cursors,
        request.timeout_s,
    )
    .await?;
    Ok(Json(WaitResponse { changed }))
}
