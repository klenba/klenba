//! A namespace object's calls, which the Worker's front door composes through
//! [`crate::stubs::NamespaceStub`]. Each runs as one call ([`in_call`]), and errors come
//! back as the API's JSON `ErrorBody`.

use klenba_core::ChunkId;
use klenba_protocol::export::{BackupPage, NamespaceExport, NamespaceReport};
use klenba_protocol::{
    ChangesResponse, CommitResponse, DeviceId, MissingChunksRequest, MissingChunksResponse, Op,
    RevisionsResponse,
};
use klenba_rules::blob::BlobName;
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::namespace::{Namespace, QuotaLimit, RecordOutcome};
use klenba_rules::notify::LocalNotifier;
use serde::{Deserialize, Serialize};
use worker::{Method, Request, Response, Result, State};

use crate::call::in_call;
use crate::cleanup;
use crate::r2::{Chunks, NoBytes};
use crate::storage::{DoStore, PageLimits};
use crate::wire::{answer, error};

/// A namespace on its object: storage on the object's SQLite. Its chunk bytes are in R2,
/// reached outside calls ([`crate::r2`]).
pub type ObjectNamespace = Namespace<DoStore, NoBytes, LocalNotifier>;

/// `POST commit`: the device committing and the time, with the operations.
#[derive(Serialize, Deserialize)]
pub struct CommitCall {
    #[serde(with = "klenba_protocol::codec::hex")]
    pub device: DeviceId,
    pub now: i64,
    pub ops: Vec<Op>,
}

/// `POST record`: a chunk whose bytes are stored under `name` (none: the old, unnamed
/// form), recorded against `quota` if there is one.
#[derive(Serialize, Deserialize)]
pub struct RecordCall {
    #[serde(with = "klenba_protocol::codec::hex")]
    pub id: ChunkId,
    pub size: u64,
    pub name: Option<String>,
    pub now: i64,
    pub quota: Option<Quota>,
}

#[derive(Serialize, Deserialize)]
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
#[derive(Serialize, Deserialize)]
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

/// The header a backup's page answers with: the sequence value the page ends at, so the
/// Worker can ask for the next without reading the page.
pub const PAGE_END: &str = "X-Klenba-Page-End";

/// The query of `GET backup_page`: `?after=N&upto=S`, and optionally lower limits than
/// the deployed ones, `&revisions=R&refs=C`, for tests.
fn backup_page_query(req: &Request) -> Result<(u64, u64, PageLimits)> {
    let url = req.url()?;
    let value = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.parse::<u64>().ok())
    };
    let small = |key: &str| value(key).and_then(|v| u32::try_from(v).ok());
    let limits = PageLimits::at_most(small("revisions"), small("refs"));
    Ok((
        value("after").unwrap_or(0),
        value("upto").unwrap_or(0),
        limits,
    ))
}

fn chunk_id(text: &str) -> ApiResult<ChunkId> {
    ChunkId::from_hex(text).ok_or_else(ApiError::not_found)
}

/// Runs the call named by `call`, the path after `/ns/<id>/`.
pub async fn handle(
    state: &State,
    store: &DoStore,
    chunks: &Chunks,
    ns: ObjectNamespace,
    mut req: Request,
    call: &[&str],
) -> Result<Response> {
    match (req.method(), call) {
        (Method::Post, ["commit"]) => {
            let c: CommitCall = req.json().await?;
            let results = in_call(state, &store.0, async move {
                ns.commit(c.device, &c.ops, c.now).await
            })
            .await?;
            answer(results.map(|results| CommitResponse { results }))
        }
        (Method::Get, ["changes"]) => {
            let (since, limit) = page(&req)?;
            let page: ApiResult<ChangesResponse> =
                in_call(
                    state,
                    &store.0,
                    async move { ns.changes(since, limit).await },
                )
                .await?;
            answer(page)
        }
        (Method::Get, ["revisions"]) => {
            let (since, limit) = page(&req)?;
            let page: ApiResult<RevisionsResponse> =
                in_call(
                    state,
                    &store.0,
                    async move { ns.revisions(since, limit).await },
                )
                .await?;
            answer(page)
        }
        (Method::Post, ["missing"]) => {
            let r: MissingChunksRequest = req.json().await?;
            let missing = in_call(state, &store.0, async move { ns.missing(&r.ids).await }).await?;
            answer(missing.map(|missing| MissingChunksResponse { missing }))
        }
        (Method::Get, ["chunk", id]) => {
            let id = match chunk_id(id) {
                Ok(id) => id,
                Err(e) => return error(e),
            };
            let name = in_call(state, &store.0, async move { ns.chunk_name(id).await }).await?;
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
            let outcome = in_call(state, &store.0, async move {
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
            answer(in_call(state, &store.0, async move { ns.usage().await }).await?)
        }
        (Method::Get, ["seq"]) => {
            answer(in_call(state, &store.0, async move { ns.seq().await }).await?)
        }
        (Method::Post, ["cleanup"]) => {
            let Now { now } = req.json().await?;
            answer(cleanup::cleanup(state, store, chunks, &ns, now).await?)
        }
        (Method::Post, ["sweep"]) => {
            let Now { now } = req.json().await?;
            answer(cleanup::sweep(state, store, chunks, &ns, now).await?)
        }
        (Method::Post, ["purge"]) => answer(cleanup::purge(state, store, chunks, &ns).await?),
        (Method::Post, [call @ ("import" | "import_dry_run")]) => {
            let export: NamespaceExport = req.json().await?;
            if export.id != ns.id() {
                return error(ApiError::malformed("the rows are another namespace's"));
            }
            let dry_run = *call == "import_dry_run";
            let imported = crate::import::import_namespace(store.clone(), export, dry_run);
            answer(in_call(state, &store.0, imported).await?)
        }
        (Method::Get, ["report"]) => {
            let report = crate::import::namespace_report(store.clone(), ns.id());
            answer(in_call(state, &store.0, report).await?)
        }
        (Method::Get, ["export"]) => {
            let export = crate::import::namespace_export(store.clone(), ns.id());
            answer(in_call(state, &store.0, export).await?)
        }
        (Method::Get, ["backup_start"]) => {
            let report = crate::import::backup_start(store.clone(), ns.id());
            answer(in_call(state, &store.0, report).await?)
        }
        (Method::Get, ["backup_page"]) => {
            let (after, upto, limits) = backup_page_query(&req)?;
            let page = crate::import::backup_page(store.clone(), ns.id(), after, upto, limits);
            match in_call(state, &store.0, page).await? {
                Ok((page, end)) => {
                    let mut response = Response::from_json(&page)?;
                    response.headers_mut().set(PAGE_END, &end.to_string())?;
                    Ok(response)
                }
                Err(e) => error(e),
            }
        }
        (Method::Post, ["restore_status"]) => {
            let report: NamespaceReport = req.json().await?;
            if report.id != ns.id() {
                return error(ApiError::malformed("the report is another namespace's"));
            }
            let status = crate::import::restore_status(store.clone(), report);
            answer(in_call(state, &store.0, status).await?)
        }
        (Method::Post, ["restore_page"]) => {
            let page: BackupPage = req.json().await?;
            let restored = crate::import::restore_page(store.clone(), ns.id(), page);
            answer(in_call(state, &store.0, restored).await?)
        }
        (Method::Post, ["restore_finish"]) => {
            let report: NamespaceReport = req.json().await?;
            if report.id != ns.id() {
                return error(ApiError::malformed("the report is another namespace's"));
            }
            let finished = crate::import::restore_finish(store.clone(), report);
            answer(in_call(state, &store.0, finished).await?)
        }
        _ => error(ApiError::not_found()),
    }
}
