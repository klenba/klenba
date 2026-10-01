//! A namespace object's calls: what the Worker's front door will compose. Each runs as
//! one call ([`in_call`]), and errors come back as the API's JSON `ErrorBody`.

use klenba_core::ChunkId;
use klenba_protocol::{
    ChangesResponse, CommitResponse, DeviceId, ErrorBody, MissingChunksRequest,
    MissingChunksResponse, Op, RevisionsResponse,
};
use klenba_rules::blob::BlobName;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::memory::MemoryBlobs;
use klenba_rules::namespace::{Namespace, QuotaLimit, RecordOutcome};
use klenba_rules::notify::LocalNotifier;
use serde::{Deserialize, Serialize};
use worker::{Method, Request, Response, Result, State};

use crate::call::in_call;
use crate::storage::DoStore;

/// A namespace on its object: storage on the object's SQLite; chunk bytes and waiters in
/// its memory until R2 and alarms arrive.
pub type ObjectNamespace = Namespace<DoStore, MemoryBlobs, LocalNotifier>;

/// `POST commit`: the device committing and the time, with the operations.
#[derive(Deserialize)]
pub struct CommitCall {
    #[serde(with = "klenba_protocol::codec::hex")]
    pub device: DeviceId,
    pub now: i64,
    pub ops: Vec<Op>,
}

/// `POST record`: a chunk whose bytes are stored under `name` (none: the old, unnamed
/// form), recorded against `quota` if there is one.
#[derive(Deserialize)]
pub struct RecordCall {
    #[serde(with = "klenba_protocol::codec::hex")]
    pub id: ChunkId,
    pub size: u64,
    pub name: Option<String>,
    pub now: i64,
    pub quota: Option<Quota>,
}

#[derive(Deserialize)]
pub struct Quota {
    pub quota: u64,
    pub used_elsewhere: u64,
}

/// `POST record`'s answer: `recorded`, `already_stored` or `over_quota`.
#[derive(Serialize, Deserialize)]
pub struct Recorded {
    pub outcome: String,
}

/// `POST cleanup` and `POST sweep`: the time to judge age by.
#[derive(Deserialize)]
pub struct Now {
    pub now: i64,
}

/// The query of a feed: `?since=N&limit=M`.
fn page(req: &Request) -> Result<(u64, Option<u32>)> {
    let url = req.url()?;
    let value = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    let since = value("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    let limit = value("limit").and_then(|v| v.parse().ok());
    Ok((since, limit))
}

/// An answer: the value as JSON, or the error as the API's `ErrorBody`.
fn answer<T: Serialize>(result: ApiResult<T>) -> Result<Response> {
    match result {
        Ok(value) => Response::from_json(&value),
        Err(e) => error(e),
    }
}

fn error(e: ApiError) -> Result<Response> {
    let status = e.code.http_status();
    Ok(Response::from_json(&ErrorBody {
        error: e.code,
        message: e.message,
    })?
    .with_status(status))
}

fn chunk_id(text: &str) -> ApiResult<ChunkId> {
    ChunkId::from_hex(text).ok_or_else(ApiError::not_found)
}

/// Runs the call named by `call`, the path after `/ns/<id>/`.
pub async fn handle(
    state: &State,
    store: &DoStore,
    ns: ObjectNamespace,
    mut req: Request,
    call: &[&str],
) -> Result<Response> {
    match (req.method(), call) {
        (Method::Post, ["commit"]) => {
            let c: CommitCall = req.json().await?;
            let results = in_call(state, store, async move {
                ns.commit(c.device, &c.ops, c.now).await
            })
            .await?;
            answer(results.map(|results| CommitResponse { results }))
        }
        (Method::Get, ["changes"]) => {
            let (since, limit) = page(&req)?;
            let page: ApiResult<ChangesResponse> =
                in_call(state, store, async move { ns.changes(since, limit).await }).await?;
            answer(page)
        }
        (Method::Get, ["revisions"]) => {
            let (since, limit) = page(&req)?;
            let page: ApiResult<RevisionsResponse> =
                in_call(
                    state,
                    store,
                    async move { ns.revisions(since, limit).await },
                )
                .await?;
            answer(page)
        }
        (Method::Post, ["missing"]) => {
            let r: MissingChunksRequest = req.json().await?;
            let missing = in_call(state, store, async move { ns.missing(&r.ids).await }).await?;
            answer(missing.map(|missing| MissingChunksResponse { missing }))
        }
        (Method::Get, ["chunk", id]) => {
            let id = match chunk_id(id) {
                Ok(id) => id,
                Err(e) => return error(e),
            };
            let name = in_call(state, store, async move { ns.chunk_name(id).await }).await?;
            match name {
                Ok(Some(name)) => Response::from_json(&name.as_db()),
                Ok(None) => error(ApiError::not_found()),
                Err(e) => error(e),
            }
        }
        (Method::Post, ["record"]) => {
            let r: RecordCall = req.json().await?;
            let id = r.id;
            let name = BlobName::from_db(r.name);
            let quota = r.quota.map(|q| QuotaLimit {
                quota: q.quota,
                used_elsewhere: q.used_elsewhere,
            });
            let outcome = in_call(state, store, async move {
                ns.record_chunk(id, r.size, &name, r.now, quota).await
            })
            .await?;
            answer(outcome.map(|outcome| {
                Recorded {
                    outcome: match outcome {
                        RecordOutcome::Recorded => "recorded",
                        RecordOutcome::AlreadyStored => "already_stored",
                        RecordOutcome::OverQuota => "over_quota",
                    }
                    .to_owned(),
                }
            }))
        }
        (Method::Get, ["usage"]) => {
            answer(in_call(state, store, async move { ns.usage().await }).await?)
        }
        (Method::Get, ["seq"]) => {
            answer(in_call(state, store, async move { ns.seq().await }).await?)
        }
        (Method::Post, ["cleanup"]) => {
            let Now { now } = req.json().await?;
            answer(in_call(state, store, async move { ns.cleanup(now).await }).await?)
        }
        (Method::Post, ["sweep"]) => {
            let Now { now } = req.json().await?;
            answer(in_call(state, store, async move { ns.sweep(now).await }).await?)
        }
        _ => error(ApiError::not_found()),
    }
}
