//! A namespace object's cleanup by alarm (design D3). An upload arms it, unless it is
//! armed already, for a day and an hour later: just past both cutoffs. It removes the
//! chunks never committed, then the leftover bytes, and sets itself again only if the
//! namespace has had uploads since it was armed, so an idle namespace costs nothing.

use std::time::Duration;

use klenba_core::NamespaceId;
use worker::{Date, Error, Result, SqlStorageValue as V, State, console_warn};

use crate::cleanup;
use crate::r2::{Chunks, NoBytes};
use crate::routes::ObjectNamespace;
use crate::sql::{SqlTx, blob};
use crate::storage::DoStore;

/// How long after an upload the alarm runs.
pub const AFTER: Duration = Duration::from_secs(25 * 60 * 60);

/// The upkeep schema's migrations, oldest first: append, never change one.
pub const MIGRATIONS: &[&[&str]] = &[&[SCHEMA_1]];

const SCHEMA_1: &str = "CREATE TABLE IF NOT EXISTS upkeep (id INTEGER PRIMARY KEY \
                          CHECK (id = 1), namespace BLOB NOT NULL, armed_at INTEGER NOT NULL, \
                          recorded_at INTEGER NOT NULL)";

fn millis() -> i64 {
    Date::now().as_millis() as i64
}

/// Runs one statement, outside any call, and keeps it.
fn exec(store: &DoStore, query: &str, bindings: Vec<V>) -> Result<()> {
    let mut tx: SqlTx = store.0.tx();
    tx.write(query, bindings)
        .map_err(|e| Error::RustError(e.to_string()))?;
    tx.commit();
    Ok(())
}

/// Notes an upload coming (`recorded` false: its missing check) or recorded, and arms the
/// alarm unless it is armed. A failure is only logged: the next upload arms it.
pub async fn note_upload(state: &State, store: &DoStore, namespace: NamespaceId, recorded: bool) {
    if let Err(e) = arm(state, store, namespace, recorded).await {
        console_warn!("could not arm the cleanup alarm: {e}");
    }
}

async fn arm(state: &State, store: &DoStore, namespace: NamespaceId, recorded: bool) -> Result<()> {
    exec(
        store,
        "INSERT INTO upkeep (id, namespace, armed_at, recorded_at) VALUES (1, ?, 0, 0) \
         ON CONFLICT (id) DO NOTHING",
        vec![blob(namespace.as_bytes())],
    )?;
    if recorded {
        exec(
            store,
            "UPDATE upkeep SET recorded_at = ?",
            vec![V::Integer(millis())],
        )?;
    }
    let storage = state.storage();
    if storage.get_alarm().await?.is_none() {
        storage.set_alarm(AFTER).await?;
        exec(
            store,
            "UPDATE upkeep SET armed_at = ?",
            vec![V::Integer(millis())],
        )?;
    }
    Ok(())
}

/// What one run removed.
#[derive(serde::Serialize)]
pub struct Removed {
    pub chunks: usize,
    pub leftovers: usize,
}

/// The alarm's work, as if at `now` (Unix seconds): cleanup, then the sweep, then the
/// alarm again if there were uploads since it was armed.
pub async fn run(
    state: &State,
    store: &DoStore,
    chunks: &Chunks,
    notifier: &klenba_rules::notify::LocalNotifier,
    now: i64,
) -> Result<Removed> {
    let mut tx = store.0.tx();
    let row = tx
        .row(
            "SELECT namespace, armed_at, recorded_at FROM upkeep WHERE id = 1",
            vec![],
        )
        .map_err(|e| Error::RustError(e.to_string()))?;
    let Some(row) = row else {
        // Never armed by an upload: nothing was ever stored.
        return Ok(Removed {
            chunks: 0,
            leftovers: 0,
        });
    };
    let read = |e: klenba_rules::store::StoreError| Error::RustError(e.to_string());
    let namespace = NamespaceId::from_bytes(row.bytes(0).map_err(read)?);
    let (armed_at, recorded_at) = (row.int(1).map_err(read)?, row.int(2).map_err(read)?);

    let ns: ObjectNamespace =
        ObjectNamespace::new(store.clone(), NoBytes, notifier.clone(), namespace);
    let failed = |e: klenba_rules::error::ApiError| Error::RustError(e.to_string());
    let removed = Removed {
        chunks: cleanup::cleanup(state, store, chunks, &ns, now)
            .await?
            .map_err(failed)?,
        leftovers: cleanup::sweep(state, store, chunks, &ns, now)
            .await?
            .map_err(failed)?,
    };

    let storage = state.storage();
    if recorded_at > armed_at && storage.get_alarm().await?.is_none() {
        storage.set_alarm(AFTER).await?;
        exec(
            store,
            "UPDATE upkeep SET armed_at = ?",
            vec![V::Integer(millis())],
        )?;
    }
    Ok(removed)
}
