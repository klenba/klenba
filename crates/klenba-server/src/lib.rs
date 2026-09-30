//! The klenba server: HTTP API, sync rules, storage and admin commands.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

pub mod accounts;
pub mod admin;
pub mod blob;
pub mod chunks;
pub mod clock;
pub mod config;
pub mod datadir;
pub mod error;
pub mod http;
pub mod move_chunks;
pub mod namespace;
pub mod notify;
pub mod store;
pub mod sync;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod throttle;

use blob::Blobs;
use clock::Clock;
use config::Config;
use datadir::DataDir;
use http::AppState;
use klenba_core::NamespaceId;
use namespace::Namespace;
use notify::LocalNotifier;
use store::SqliteStore;
use throttle::Throttle;

impl AppState {
    /// State for an opened data directory.
    pub fn new(data: DataDir, clock: Clock, config: &Config) -> AppState {
        AppState {
            store: data.store,
            blobs: data.blobs,
            notifier: LocalNotifier::default(),
            clock,
            secret: Arc::new(data.secret),
            throttle: Throttle::default(),
            trusted_proxies: Arc::new(config.trusted_proxies.clone()),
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
            throttle: Throttle::default(),
            trusted_proxies: Arc::new(Vec::new()),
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

/// How often uncommitted chunks are looked for.
pub const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Leftover bytes are swept with every this many cleanups (once a day), from the first.
pub const SWEEP_EVERY: u32 = 24;

/// Serves the API on `listener` until `shutdown` completes, cleaning up uncommitted
/// chunks every hour and sweeping leftover bytes once a day meanwhile.
pub async fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let cleaner = tokio::spawn({
        let state = state.clone();
        async move {
            let mut tick = tokio::time::interval(CLEANUP_INTERVAL);
            let mut cleanups: u32 = 0;
            loop {
                tick.tick().await;
                match chunks::cleanup(&state, state.clock.now()).await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!("removed {n} uncommitted chunks"),
                    Err(e) => tracing::warn!("chunk cleanup failed: {e}"),
                }
                if cleanups.is_multiple_of(SWEEP_EVERY) {
                    match chunks::sweep(&state, state.clock.now()).await {
                        Ok(0) => {}
                        Ok(n) => tracing::info!("removed {n} leftover chunk blobs"),
                        Err(e) => tracing::warn!("sweeping leftover chunk blobs failed: {e}"),
                    }
                }
                cleanups = cleanups.wrapping_add(1);
            }
        }
    });
    let app = http::router(state);
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    cleaner.abort();
    result
}
