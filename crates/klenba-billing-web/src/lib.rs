//! The hosted service's public Worker (the `hosted-service` change, D3). It holds the
//! provisioning token and no other credential for the API, so a flaw in it can give
//! accounts away but cannot delete one (D8).
//!
//! It answers a health request, checks the signature of Paddle's events and acts on them
//! (a first payment makes an invite, a changed state changes the quota), and takes a
//! customer's choice of another name when theirs was taken after they paid. The pages and
//! the daily lapse pass are tasks 7 and 5.2; the rules they run are in `klenba-billing`.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod events;
mod mailer;

use klenba_billing::payments::Chosen;
use klenba_billing::signature;
use serde::Deserialize;
use worker::{
    Context, Date, Env, Method, Request, Response, Result, console_error, console_log, event,
};

/// The commit this Worker was built from, as the API Worker reports its own.
const COMMIT: &str = env!("KLENBA_COMMIT");

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    console_error_panic_hook::set_once();
    let path = req.path();
    match path.as_str() {
        "/health" => Response::from_json(&serde_json::json!({ "status": "ok", "version": COMMIT })),
        "/paddle/webhook" => webhook(req, &env).await,
        "/v1/choose-name" => choose_name(req, &env).await,
        #[cfg(feature = "test-routes")]
        "/__test/store" => test_routes::store_contract(&env).await,
        #[cfg(feature = "test-routes")]
        "/__test/codes" => test_routes::codes_contract(&env).await,
        #[cfg(feature = "test-routes")]
        "/__test/pickups" => test_routes::pickups_contract(&env).await,
        #[cfg(feature = "test-routes")]
        "/__test/names" => test_routes::names_contract(&env).await,
        _ => {
            let _ = env;
            Response::error("not found", 404)
        }
    }
}

/// Paddle's events. Nothing is believed until the signature verifies (task 4.2). A verified
/// event is acted on and answered 200; a failure is a 500, which Paddle answers by trying the
/// event again, and the rules are safe to run twice.
async fn webhook(mut req: Request, env: &Env) -> Result<Response> {
    if req.method() != Method::Post {
        return Response::error("method not allowed", 405);
    }
    let Ok(secret) = env.secret("PADDLE_WEBHOOK_SECRET") else {
        console_error!("the webhook secret is not set");
        return Response::error("not configured", 500);
    };
    let header = req.headers().get("Paddle-Signature")?;
    let body = req.bytes().await?;
    let now = i64::try_from(Date::now().as_millis() / 1_000).unwrap_or(i64::MAX);
    match signature::verify(&secret.to_string(), header.as_deref(), &body, now) {
        Ok(()) => match events::handle(env, &body, now).await {
            Ok(()) => Response::ok("ok"),
            Err(e) => {
                console_error!("an event failed: {e}");
                Response::error("failed", 500)
            }
        },
        Err(reason) => {
            // The reason is the log's; the sender is told the same of every rejection.
            console_log!("a webhook was rejected: {reason:?}");
            Response::error("rejected", 400)
        }
    }
}

/// The page that lets a customer choose another name lives at klenba.app and calls this
/// Worker from there, so this is the one origin it answers.
const PAGE_ORIGIN: &str = "https://klenba.app";

/// What a request to choose another name carries.
#[derive(Deserialize)]
struct ChooseRequest {
    token: String,
    username: String,
}

fn with_cors(mut response: Response) -> Result<Response> {
    let headers = response.headers_mut();
    headers.set("Access-Control-Allow-Origin", PAGE_ORIGIN)?;
    headers.set("Access-Control-Allow-Methods", "POST, OPTIONS")?;
    headers.set("Access-Control-Allow-Headers", "Content-Type")?;
    headers.set("Vary", "Origin")?;
    Ok(response)
}

fn status(code: u16, status: &str) -> Result<Response> {
    with_cors(Response::from_json(&serde_json::json!({ "status": status }))?.with_status(code))
}

/// A customer whose name was taken after they paid chooses another, with the token in
/// their email (D15). The answers say what happened and nothing else.
async fn choose_name(mut req: Request, env: &Env) -> Result<Response> {
    match req.method() {
        Method::Options => return with_cors(Response::empty()?.with_status(204)),
        Method::Post => {}
        _ => return Response::error("method not allowed", 405),
    }
    let Ok(body) = req.json::<ChooseRequest>().await else {
        return status(400, "invalid");
    };
    let services = match events::Services::from_env(env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("choosing a name failed: {e}");
            return status(500, "error");
        }
    };
    let now = i64::try_from(Date::now().as_millis() / 1_000).unwrap_or(i64::MAX);
    match services
        .payment()
        .choose(&body.token, &body.username, now)
        .await
    {
        Ok(Chosen::Provisioned) => status(200, "provisioned"),
        Ok(Chosen::NoSuchToken) => status(404, "unknown"),
        Ok(Chosen::Invalid) => status(400, "invalid"),
        Ok(Chosen::Taken) => status(409, "taken"),
        Ok(Chosen::AlreadyChosen) => status(409, "already_chosen"),
        Ok(Chosen::NotPaid) => status(409, "not_paid"),
        Err(e) => {
            console_error!("choosing a name failed: {e}");
            status(500, "error")
        }
    }
}

#[cfg(feature = "test-routes")]
mod test_routes {
    use klenba_billing::cloudflare::{D1Codes, D1Names, D1Pickups, D1Store};
    use klenba_billing::testing::{
        codes_contract, names_contract, pickups_contract, store_contract,
    };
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

    /// Runs the pickups' contract on the Worker's D1 database.
    pub async fn pickups_contract(env: &Env) -> Result<Response> {
        let pickups = match D1Pickups::new(env, "DB") {
            Ok(pickups) => pickups,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match pickups_contract::run(&pickups).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }

    /// Runs the name requests' contract on the Worker's D1 database.
    pub async fn names_contract(env: &Env) -> Result<Response> {
        let names = match D1Names::new(env, "DB") {
            Ok(names) => names,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match names_contract::run(&names).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }
}
