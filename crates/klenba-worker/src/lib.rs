//! klenba's server as a Cloudflare Worker: the API's front door ([`front`]), one Accounts
//! object for the whole server ([`accounts`]), and each namespace on its own Durable
//! Object, all on their objects' SQLite and running the rules from `klenba-rules`.
//!
//! Chunk bytes are in R2 ([`r2`]), each namespace cleans up by its own alarm
//! ([`upkeep`]), and an hourly cron trigger backs everything up ([`backup`]).
//! `wrangler.toml` deploys it (docs/server.md), and the tests in `tests/` run it under
//! Miniflare.
//!
//! The crate builds natively too, for clippy and for those tests' sake, but only runs in
//! workerd. A panic there leaves the instance unusable and its request unanswered, so
//! the code that serves requests neither unwraps nor panics.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

pub mod account_store;
pub mod accounts;
pub mod backup;
pub mod body;
pub mod call;
pub mod cleanup;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod front;
pub mod import;
pub mod logging;
pub mod r2;
pub mod routes;
pub mod sql;
pub mod storage;
pub mod stubs;
pub mod upkeep;
pub mod wire;

use worker::*;

use klenba_core::NamespaceId;
use klenba_protocol::ErrorCode;
use klenba_protocol::limits::MAX_JSON_BODY;
use klenba_rules::error::ApiError;
use klenba_rules::namespace::Namespace;
use klenba_rules::notify::LocalNotifier;
use r2::NoBytes;
use sql::Sql;
use storage::{DoStore, MIGRATIONS};

/// The Accounts object of the deployed Worker.
pub const ACCOUNTS: &str = "accounts";

/// Where a request goes.
#[derive(Debug, PartialEq, Eq)]
pub enum Target<'a> {
    /// The front door, with the path it routes by, and the test instance whose
    /// Accounts object to use, if any.
    Front {
        instance: Option<&'a str>,
        path: &'a str,
    },
    /// A klenba-rules accounts case, in a new Accounts object.
    #[cfg(feature = "conformance")]
    NewAccounts,
    /// A klenba-rules namespace case, in a new namespace object.
    #[cfg(feature = "conformance")]
    NewNamespace,
    /// A test instance's Accounts object, for the calls only tests make.
    #[cfg(feature = "conformance")]
    InstanceAccounts(&'a str),
    /// A namespace object's own calls, as change 1's tests make them.
    #[cfg(feature = "conformance")]
    Namespace(&'a str),
    /// A test instance's hourly backup check, on its clock.
    #[cfg(feature = "conformance")]
    BackupCheck(&'a str),
    /// A test instance's restore of a backup, stopped after some pages.
    #[cfg(feature = "conformance")]
    RestoreStopped(&'a str),
    /// An object in the bucket by key, for tests to look inside backups and plant them.
    #[cfg(feature = "conformance")]
    Bucket(&'a str),
}

impl Target<'_> {
    /// Whether this is a test route: anything but the front door itself.
    pub fn is_test(&self) -> bool {
        !matches!(self, Target::Front { instance: None, .. })
    }
}

/// The header a test sends to use the test routes: the admin token. A build with them is
/// deployed only to test, but is then on the internet.
#[cfg(feature = "conformance")]
pub const TEST_TOKEN: &str = "X-Klenba-Test-Token";

/// Where the request for `path` goes. Without the `conformance` feature, everything goes
/// to the front door.
pub fn target(path: &str) -> Target<'_> {
    #[cfg(feature = "conformance")]
    {
        if path.starts_with("/__conformance/accounts/") {
            return Target::NewAccounts;
        }
        if let Some(key) = path.strip_prefix("/__conformance/bucket/") {
            return Target::Bucket(key);
        }
        if path.starts_with("/__conformance/") {
            return Target::NewNamespace;
        }
        if let Some(rest) = path.strip_prefix("/__test/") {
            let (instance, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if rest == "__backup_check" {
                return Target::BackupCheck(instance);
            }
            if rest == "__restore_stopped" {
                return Target::RestoreStopped(instance);
            }
            if rest.starts_with("__") {
                return Target::InstanceAccounts(instance);
            }
            return Target::Front {
                instance: Some(instance),
                path: rest,
            };
        }
        if let Some(rest) = path.strip_prefix("/ns/") {
            return Target::Namespace(rest.split('/').next().unwrap_or_default());
        }
    }
    Target::Front {
        instance: None,
        path,
    }
}

/// The hourly cron trigger (`wrangler.toml`): a backup of the deployed Worker when one is
/// due (`backup`). A failure is tried again an hour later.
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    logging::init();
    match backup::hourly(&env, ACCOUNTS, now(), backup::Sizes::DEFAULT).await {
        Ok(Some((name, size))) => console_log!("backed up as {name} ({size} bytes)"),
        Ok(None) => {}
        Err(e) => console_error!("a backup failed ({e}); the next hourly check tries again"),
    }
}

/// Answers the request, and logs each one to the front door (`logging::request`), those
/// refused before it routes them included.
#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    logging::init();
    let started = Date::now().as_millis();
    let path = req.path();
    let route = match target(&path) {
        Target::Front { path, .. } => Some(front::route(&req.method(), path).name()),
        #[cfg(feature = "conformance")]
        _ => None,
    };
    let response = serve(&req, &env).await;
    if let Some(route) = route {
        // workerd answers an error with a 500.
        let status = response.as_ref().map_or(500, Response::status_code);
        let ms = Date::now().as_millis().saturating_sub(started);
        logging::request(route, req.method().as_ref(), status, ms);
    }
    response
}

async fn serve(req: &Request, env: &Env) -> Result<Response> {
    // Every body is read whole before anything else, except an upload's, which streams
    // into R2 without the Worker holding it (`front`).
    let path = req.path();
    let target = target(&path);
    let streamed = matches!(&target, Target::Front { path, .. }
        if front::route(&req.method(), path).streams_body());
    let body = if streamed {
        body::Body::empty()
    } else {
        match body::Body::read_limited(req, MAX_JSON_BODY).await {
            Ok(Some(body)) => body,
            // As the front door would answer it, unheld.
            Ok(None) => {
                let refused = ApiError::new(ErrorCode::TooLarge, "length limit exceeded");
                return wire::error(refused);
            }
            Err(e) => {
                let unread = format!("the request body could not be read: {e}");
                return wire::error(ApiError::malformed(unread));
            }
        }
    };
    #[cfg(feature = "conformance")]
    if target.is_test() {
        let configured = env.var(front::ADMIN_TOKEN).ok().map(|v| v.to_string());
        let sent = req
            .headers()
            .get(TEST_TOKEN)?
            .map(|token| format!("Bearer {token}"));
        if front::admin_access(configured.as_deref(), sent.as_deref())
            != front::AdminAccess::Allowed
        {
            // As if there were no such route; an upload's body is read through first.
            body::drain(req).await;
            return wire::error(ApiError::not_found());
        }
    }
    match target {
        Target::Front { instance, path } => {
            let (accounts, now) = match instance {
                None => (ACCOUNTS.to_owned(), now()),
                #[cfg(feature = "conformance")]
                Some(instance) => match conformance::instance(env, instance).await {
                    Ok(found) => found,
                    Err(e) => return wire::error(e),
                },
                #[cfg(not(feature = "conformance"))]
                Some(_) => return wire::error(ApiError::not_found()),
            };
            let front = front::Front {
                env,
                req,
                path,
                body: &body,
                accounts: &accounts,
                now,
            };
            match front.answer().await {
                Ok(response) => Ok(response),
                Err(e) => wire::error(e),
            }
        }
        #[cfg(feature = "conformance")]
        Target::NewAccounts => {
            let stub = env.durable_object("ACCOUNTS")?.unique_id()?.get_stub()?;
            forward(stub, req, &body).await
        }
        #[cfg(feature = "conformance")]
        Target::NewNamespace => {
            let stub = env.durable_object("NAMESPACE")?.unique_id()?.get_stub()?;
            forward(stub, req, &body).await
        }
        #[cfg(feature = "conformance")]
        Target::InstanceAccounts(instance) => {
            let name = conformance::accounts_name(instance);
            let stub = env
                .durable_object("ACCOUNTS")?
                .id_from_name(&name)?
                .get_stub()?;
            forward(stub, req, &body).await
        }
        #[cfg(feature = "conformance")]
        Target::BackupCheck(instance) => conformance::backup_check(env, instance, req).await,
        #[cfg(feature = "conformance")]
        Target::RestoreStopped(instance) => conformance::restore_stopped(env, instance, req).await,
        #[cfg(feature = "conformance")]
        Target::Bucket(key) => conformance::bucket(env, req.method(), key, &body.to_vec()).await,
        #[cfg(feature = "conformance")]
        Target::Namespace(id) => {
            let stub = env
                .durable_object("NAMESPACE")?
                .id_from_name(id)?
                .get_stub()?;
            forward(stub, req, &body).await
        }
    }
}

/// What an object whose schema could not be brought up to date answers every call.
pub(crate) fn unavailable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "the server cannot use its database just now; try again later",
    )
}

/// The time, in whole seconds.
pub fn now() -> i64 {
    (Date::now().as_millis() / 1000) as i64
}

/// Sends the request, its body already read, on to an object.
#[cfg(feature = "conformance")]
async fn forward(stub: Stub, req: &Request, body: &body::Body) -> Result<Response> {
    let mut init = RequestInit::new();
    init.with_method(req.method())
        .with_headers(req.headers().clone());
    if !body.is_empty() {
        init.with_body(Some(body.js().into()));
    }
    stub.fetch_with_request(Request::new_with_init(req.url()?.as_str(), &init)?)
        .await
}

/// A build without the `conformance` feature sends everything to the front door, whose
/// routes are only `/v1`'s.
#[cfg(all(test, not(feature = "conformance")))]
mod tests {
    use super::*;

    #[test]
    fn a_production_build_has_only_the_front_door() {
        for path in [
            "/v1/health",
            "/ns/000102030405060708090a0b0c0d0e0f/seq",
            "/__conformance/namespace/tree_rules",
            "/__conformance/accounts/reachable",
            "/__test/x/v1/health",
            "/__test/x/__clock",
        ] {
            assert_eq!(
                target(path),
                Target::Front {
                    instance: None,
                    path
                }
            );
            if path != "/v1/health" {
                assert_eq!(
                    front::route(&Method::Get, path),
                    front::Route::NotFound,
                    "{path}"
                );
            }
        }
    }
}

/// One namespace: its storage and its waiters. Its chunk bytes are in R2.
#[durable_object]
pub struct NamespaceObject {
    state: State,
    env: Env,
    store: DoStore,
    notifier: LocalNotifier,
    /// Why the schema could not be brought up to date, if it could not: every call is
    /// then answered 503, and the alarm does nothing.
    broken: Option<String>,
}

impl DurableObject for NamespaceObject {
    fn new(state: State, env: Env) -> Self {
        console_error_panic_hook::set_once();
        logging::init();
        let sql = Sql::new(state.storage().sql());
        let broken = match sql
            .migrate("namespace", MIGRATIONS)
            .and_then(|()| sql.migrate("upkeep", upkeep::MIGRATIONS))
        {
            Ok(()) => None,
            Err(e) => {
                console_error!("the namespace schema did not apply: {e}");
                Some(e.to_string())
            }
        };
        NamespaceObject {
            store: DoStore(sql),
            state,
            env,
            notifier: LocalNotifier::default(),
            broken,
        }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        if self.broken.is_some() {
            return wire::error(unavailable());
        }
        let path = req.path();
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        #[cfg(feature = "conformance")]
        if let ["__conformance", "namespace", case] = parts.as_slice() {
            return conformance::run_case(self.store.clone(), case).await;
        }
        #[cfg(feature = "conformance")]
        if let ["__conformance", "schema"] = parts.as_slice() {
            return conformance::schema(&self.store.0);
        }
        let ["ns", id, call @ ..] = parts.as_slice() else {
            return Response::error("not found", 404);
        };
        let Some(id) = NamespaceId::from_hex(id) else {
            return Response::error("not found", 404);
        };
        let namespace = Namespace::new(self.store.clone(), NoBytes, self.notifier.clone(), id);
        #[cfg(feature = "conformance")]
        if let ["__rollback", how] = call {
            // Read the body, unused, before answering: an answer sent with a request body
            // still unread makes workerd reset the Worker, failing requests in flight.
            let mut req = req;
            req.bytes().await?;
            return conformance::rollback(&self.state, &self.store, id, how).await;
        }
        let chunks = r2::Chunks::new(&self.env)?;
        #[cfg(feature = "conformance")]
        if let [test @ ("__alarm" | "__alarm_time" | "__leftover" | "__stored")] = call {
            let mut req = req;
            let body = req.bytes().await?;
            let at = conformance::Upkeep {
                state: &self.state,
                store: &self.store,
                chunks: &chunks,
                notifier: &self.notifier,
            };
            return at.route(test, id, &body).await;
        }
        // An upload is coming, or was recorded: the alarm will clean up after it.
        let upload = match call {
            ["missing"] => Some(false),
            ["record"] => Some(true),
            _ => None,
        };
        if upload == Some(false) {
            upkeep::note_upload(&self.state, &self.store, id, false).await;
        }
        let answer = routes::handle(&self.state, &self.store, &chunks, namespace, req, call).await;
        if upload == Some(true) {
            upkeep::note_upload(&self.state, &self.store, id, true).await;
        }
        answer
    }

    async fn alarm(&self) -> Result<Response> {
        if let Some(why) = &self.broken {
            return Err(Error::RustError(format!("not cleaning up: {why}")));
        }
        let chunks = r2::Chunks::new(&self.env)?;
        let removed = upkeep::run(&self.state, &self.store, &chunks, &self.notifier, now()).await?;
        Response::ok(format!(
            "removed {} chunks and {} leftovers",
            removed.chunks, removed.leftovers
        ))
    }
}
