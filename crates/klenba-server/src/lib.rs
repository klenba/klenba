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
pub mod notify;
pub mod store;
pub mod sync;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod throttle;

use clock::Clock;
use config::Config;
use datadir::DataDir;
use http::AppState;
use notify::LocalNotifier;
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
}

/// How often uncommitted chunks are looked for.
pub const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Serves the API on `listener` until `shutdown` completes, cleaning up uncommitted
/// chunks every hour meanwhile.
pub async fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let cleaner = tokio::spawn({
        let state = state.clone();
        async move {
            let mut tick = tokio::time::interval(CLEANUP_INTERVAL);
            loop {
                tick.tick().await;
                match chunks::cleanup(&state.store, &state.blobs, state.clock.now()).await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!("removed {n} uncommitted chunks"),
                    Err(e) => tracing::warn!("chunk cleanup failed: {e}"),
                }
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
