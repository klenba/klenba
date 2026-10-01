//! klenba's server as a Cloudflare Worker: each namespace on its own Durable Object, with
//! its storage on the object's SQLite, running the rules from `klenba-rules`.
//!
//! Not deployable yet: there is no sign-in, no accounts object, no R2 and no alarms, and
//! the routes below are the Worker-to-object calls that the client-facing front door will
//! compose. `wrangler dev` runs it locally, and `tests/workerd.rs` tests it there.
//!
//! The crate builds natively too, for clippy and for those tests' sake, but only runs in
//! workerd.

pub mod account_store;
pub mod accounts;
pub mod call;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod routes;
pub mod sql;
pub mod storage;
pub mod stubs;
pub mod wire;

use worker::*;

use klenba_core::NamespaceId;
use klenba_rules::memory::MemoryBlobs;
use klenba_rules::namespace::Namespace;
use klenba_rules::notify::LocalNotifier;
use sql::Sql;
use storage::{DoStore, SCHEMA};

/// Passes `/ns/<namespace id>/<call>` to that namespace's object. With the
/// `conformance` feature, `/__conformance/namespace/<case>` and
/// `/__conformance/accounts/<case>` run a case in a new object, and
/// `/__test/<instance>/__<call>` goes to that test instance's Accounts object.
#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let path = req.path();
    #[cfg(feature = "conformance")]
    {
        if path.starts_with("/__conformance/accounts/") {
            let stub = env.durable_object("ACCOUNTS")?.unique_id()?.get_stub()?;
            return stub.fetch_with_request(req).await;
        }
        if path.starts_with("/__conformance/") {
            let stub = env.durable_object("NAMESPACE")?.unique_id()?.get_stub()?;
            return stub.fetch_with_request(req).await;
        }
        if let ["__test", instance, call, ..] =
            path.trim_matches('/').split('/').collect::<Vec<_>>()[..]
            && call.starts_with("__")
        {
            let stub = env
                .durable_object("ACCOUNTS")?
                .id_from_name(&format!("accounts/{instance}"))?
                .get_stub()?;
            return stub.fetch_with_request(req).await;
        }
    }
    let mut parts = path.trim_matches('/').split('/');
    let (Some("ns"), Some(id)) = (parts.next(), parts.next()) else {
        return Response::error("not found", 404);
    };
    let stub = env
        .durable_object("NAMESPACE")?
        .id_from_name(id)?
        .get_stub()?;
    stub.fetch_with_request(req).await
}

/// One namespace: its storage, chunk bytes and waiters.
#[durable_object]
pub struct NamespaceObject {
    state: State,
    store: DoStore,
    blobs: MemoryBlobs,
    notifier: LocalNotifier,
}

impl DurableObject for NamespaceObject {
    fn new(state: State, _env: Env) -> Self {
        console_error_panic_hook::set_once();
        let sql = Sql::new(state.storage().sql());
        // Nothing here can fail but the database itself, and then every call will too.
        if let Err(e) = sql.apply(SCHEMA) {
            console_error!("the namespace schema did not apply: {e}");
        }
        NamespaceObject {
            store: DoStore(sql),
            state,
            blobs: MemoryBlobs::default(),
            notifier: LocalNotifier::default(),
        }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let path = req.path();
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        #[cfg(feature = "conformance")]
        if let ["__conformance", "namespace", case] = parts.as_slice() {
            return conformance::run_case(self.store.clone(), case).await;
        }
        let ["ns", id, call @ ..] = parts.as_slice() else {
            return Response::error("not found", 404);
        };
        let Some(id) = NamespaceId::from_hex(id) else {
            return Response::error("not found", 404);
        };
        let namespace = Namespace::new(
            self.store.clone(),
            self.blobs.clone(),
            self.notifier.clone(),
            id,
        );
        #[cfg(feature = "conformance")]
        if let ["__rollback", how] = call {
            // Read the body, unused, before answering: an answer sent with a request body
            // still unread makes workerd reset the Worker, failing requests in flight.
            let mut req = req;
            req.bytes().await?;
            return conformance::rollback(&self.state, &self.store, id, how).await;
        }
        routes::handle(&self.state, &self.store, namespace, req, call).await
    }
}
