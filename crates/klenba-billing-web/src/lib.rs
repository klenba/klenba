//! The hosted service's public Worker (the `hosted-service` change, D3). It holds the
//! provisioning token and no other credential for the API, so a flaw in it can give
//! accounts away but cannot delete one (D8).
//!
//! So far it answers a health request. Paddle's events, the pages and the daily lapse pass
//! are tasks 4.2 onward; the rules they run are in `klenba-billing`.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use worker::{Context, Env, Request, Response, Result, event};

/// The commit this Worker was built from, as the API Worker reports its own.
const COMMIT: &str = env!("KLENBA_COMMIT");

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    console_error_panic_hook::set_once();
    let path = req.path();
    match path.as_str() {
        "/health" => Response::from_json(&serde_json::json!({ "status": "ok", "version": COMMIT })),
        #[cfg(feature = "test-routes")]
        "/__test/store" => test_routes::store_contract(&env).await,
        #[cfg(feature = "test-routes")]
        "/__test/codes" => test_routes::codes_contract(&env).await,
        _ => {
            let _ = env;
            Response::error("not found", 404)
        }
    }
}

#[cfg(feature = "test-routes")]
mod test_routes {
    use klenba_billing::cloudflare::{D1Codes, D1Store};
    use klenba_billing::testing::{codes_contract, store_contract};
    use worker::{Env, Response, Result};

    /// Runs the record store's contract on the Worker's D1 database: 200 when it holds, 500
    /// with what failed otherwise.
    pub async fn store_contract(env: &Env) -> Result<Response> {
        let store = match D1Store::new(env, "DB") {
            Ok(store) => store,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match store_contract::run(&store).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }

    /// Runs the codes' contract on the Worker's D1 database, as [`store_contract`] does the
    /// records'.
    pub async fn codes_contract(env: &Env) -> Result<Response> {
        let codes = match D1Codes::new(env, "DB") {
            Ok(codes) => codes,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match codes_contract::run(&codes).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }
}
