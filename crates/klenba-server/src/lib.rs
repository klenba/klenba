//! The klenba server: HTTP API, sync rules, storage and admin commands.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

pub mod admin;
pub mod backup;
pub mod blob;
pub mod chunks;
pub mod clock;
pub mod config;
pub mod datadir;
pub mod health;
pub mod http;
pub mod move_chunks;
pub mod store;
pub mod sync;
#[cfg(feature = "test-support")]
pub mod testing;

// The rules, from the crate that a Worker runs too, where they always were.
pub use klenba_rules::{accounts, error, namespace, notify, throttle};

use backup::Backups;
use blob::Blobs;
use clock::Clock;
use config::Config;
use datadir::DataDir;
use http::AppState;
use klenba_core::NamespaceId;
use namespace::Namespace;
use notify::LocalNotifier;
use store::SqliteStore;

impl AppState {
    /// State for an opened data directory.
    pub fn new(data: DataDir, clock: Clock, config: &Config) -> AppState {
        let secret = Arc::new(data.secret);
        AppState {
            backups: backups(&data.store, &data.blobs, &secret, config),
            store: data.store,
            blobs: data.blobs,
            notifier: LocalNotifier::default(),
            clock,
            secret,
            trusted_proxies: Arc::new(config.trusted_proxies.clone()),
            stopping: Arc::new(tokio::sync::watch::Sender::new(false)),
        }
    }

    /// State over `store` and `blobs` alone, for tests of the rules.
    #[cfg(test)]
    pub(crate) fn for_tests(store: SqliteStore, blobs: Blobs) -> AppState {
        AppState {
            store,
            blobs,
            notifier: LocalNotifier::default(),
            clock: Clock::manual(0),
            secret: Arc::new([0; 32]),
            trusted_proxies: Arc::new(Vec::new()),
            backups: None,
            stopping: Arc::new(tokio::sync::watch::Sender::new(false)),
        }
    }

    /// The namespace `id`, with this server's storage, bucket and waiters.
    pub fn namespace(&self, id: NamespaceId) -> Namespace<SqliteStore, Blobs, LocalNotifier> {
        Namespace::new(
            self.store.clone(),
            self.blobs.clone(),
            self.notifier.clone(),
            id,
        )
    }
}

/// The server's backups: with a backup key, to the chunk bucket. The settings refuse a
/// key without the `s3` store.
pub fn backups(
    store: &SqliteStore,
    blobs: &Blobs,
    secret: &Arc<[u8; 32]>,
    config: &Config,
) -> Option<Backups> {
    match (&config.backup_key, blobs) {
        (Some(key), Blobs::S3(bucket)) => Some(Backups::new(
            store.clone(),
            config.data_dir.clone(),
            secret.clone(),
            bucket.clone(),
            key.clone(),
        )),
        _ => None,
    }
}

/// What the server does every hour, the `run`th time: backs up the database if a backup
/// is due, removes uncommitted chunks, and every [`SWEEP_EVERY`] runs from the first
/// sweeps leftover bytes. Each failure is logged; the next run tries again.
pub async fn every_hour(state: &AppState, run: u32) {
    if let Some(backups) = &state.backups
        && let Err(e) = backups.take_if_due(state.clock.now()).await
    {
        tracing::warn!("backing up the database failed: {e}; trying again in an hour");
    }
    match chunks::cleanup(state, state.clock.now()).await {
        Ok(0) => {}
        Ok(n) => tracing::info!("removed {n} uncommitted chunks"),
        Err(e) => tracing::warn!("chunk cleanup failed: {e}"),
    }
    if run.is_multiple_of(SWEEP_EVERY) {
        match chunks::sweep(state, state.clock.now()).await {
            Ok(0) => {}
            Ok(n) => tracing::info!("removed {n} leftover chunk blobs"),
            Err(e) => tracing::warn!("sweeping leftover chunk blobs failed: {e}"),
        }
    }
}

/// How often [`every_hour`] runs.
pub const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Leftover bytes are swept with every this many cleanups (once a day), from the first.
pub const SWEEP_EVERY: u32 = 24;

/// Serves the API on `listener` until `shutdown` completes, doing [`every_hour`]'s work
/// meanwhile, the first time at once.
pub async fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    if let Some(backups) = &state.backups {
        match backups.list().await {
            Ok(stored) => match stored.first() {
                Some(newest) => tracing::info!("backups on; the newest is {}", newest.name),
                None => tracing::info!("backups on; none taken yet"),
            },
            Err(e) => tracing::warn!("backups on, but the bucket could not be listed: {e}"),
        }
    }
    let cleaner = tokio::spawn({
        let state = state.clone();
        async move {
            let mut tick = tokio::time::interval(CLEANUP_INTERVAL);
            let mut run: u32 = 0;
            loop {
                tick.tick().await;
                every_hour(&state, run).await;
                run = run.wrapping_add(1);
            }
        }
    });
    // Serving again on the same state, as a test's restart does, starts afresh.
    state.stopping.send_replace(false);
    let stopping = state.stopping.clone();
    let app = http::router(state);
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        // The waits in flight answer now, so the graceful stop is left only short
        // requests to finish.
        stopping.send_replace(true);
    })
    .await;
    cleaner.abort();
    result
}
