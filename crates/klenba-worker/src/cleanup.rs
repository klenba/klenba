//! A namespace's cleanup and sweep on its object (`klenba_rules`'s two steps each): the
//! database step as one call, and the R2 work outside it, since a call may not wait.

use klenba_rules::error::ApiResult;
use worker::{Result, State, console_warn};

use crate::call::in_call;
use crate::r2::Chunks;
use crate::routes::ObjectNamespace;
use crate::storage::DoStore;

/// Removes the chunks never committed that were stored more than a day before `now`,
/// then their bytes. Returns how many. A failed delete is only logged: the sweep removes
/// leftovers.
pub async fn cleanup(
    state: &State,
    store: &DoStore,
    chunks: &Chunks,
    ns: &ObjectNamespace,
    now: i64,
) -> Result<ApiResult<usize>> {
    let namespace = ns.clone();
    let forgotten = async move { namespace.forget_stale_chunks(now).await };
    let stale = match in_call(state, &store.0, forgotten).await? {
        Ok(stale) => stale,
        Err(e) => return Ok(Err(e)),
    };
    for (id, name) in &stale {
        if let Err(e) = chunks.delete(ns.id(), *id, name).await {
            console_warn!("could not remove chunk {id}'s bytes ({e}); the sweep will");
        }
    }
    Ok(Ok(stale.len()))
}

/// Removes the bytes stored for this namespace more than a day before `now` that no chunk
/// records. Returns how many.
pub async fn sweep(
    state: &State,
    store: &DoStore,
    chunks: &Chunks,
    ns: &ObjectNamespace,
    now: i64,
) -> Result<ApiResult<usize>> {
    let listed = chunks.list(ns.id()).await?;
    let namespace = ns.clone();
    let checked = async move { namespace.unrecorded(listed, now).await };
    let leftovers = match in_call(state, &store.0, checked).await? {
        Ok(leftovers) => leftovers,
        Err(e) => return Ok(Err(e)),
    };
    for blob in &leftovers {
        chunks.delete(ns.id(), blob.id, &blob.name).await?;
    }
    Ok(Ok(leftovers.len()))
}

/// Removes everything the namespace holds, for deleting its owner: its bytes in R2, then
/// its records as one call, so that a failure part-way leaves records that still name what
/// is left and the call can be made again. The cleanup alarm is cancelled: there is
/// nothing left for it to do.
pub async fn purge(
    state: &State,
    store: &DoStore,
    chunks: &Chunks,
    ns: &ObjectNamespace,
) -> Result<ApiResult<()>> {
    for blob in chunks.list(ns.id()).await? {
        chunks.delete(ns.id(), blob.id, &blob.name).await?;
    }
    let namespace = ns.clone();
    let forgotten = async move { namespace.forget_everything().await };
    match in_call(state, &store.0, forgotten).await? {
        Ok(()) => {
            state.storage().delete_alarm().await?;
            Ok(Ok(()))
        }
        Err(e) => Ok(Err(e)),
    }
}
