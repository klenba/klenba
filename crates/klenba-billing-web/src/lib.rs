//! The hosted service's public Worker (the `hosted-service` change, D3). It holds the
//! provisioning token and no other credential for the API, so a flaw in it can give
//! accounts away but cannot delete one (D8).
//!
//! It answers a health request, checks the signature of Paddle's events and acts on them
//! (a first payment makes an invite, a changed state changes the quota), and answers the
//! pages at klenba.app: whether a username is free, what the page after paying shows (the
//! invite code, once), and a customer's choice of another name when theirs was taken after
//! they paid. The daily lapse pass is task 5.2; the rules are in `klenba-billing`.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod events;
mod mailer;

use klenba_billing::checkout::{Availability, Landing, availability};
use klenba_billing::paddle::is_transaction_id;
use klenba_billing::payments::Chosen;
use klenba_billing::returning::{Asked, Checked};
use klenba_billing::signature;
use serde::Deserialize;
use worker::{
    Context, Date, Env, Method, Request, Response, Result, ScheduleContext, ScheduledEvent,
    console_error, console_log, event,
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
        "/v1/username" => username(req, &env).await,
        "/v1/checkout/status" => checkout_status(req, &env).await,
        "/v1/return/ask" => return_ask(req, &env).await,
        "/v1/return/check" => return_check(req, &env).await,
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

/// The daily cron trigger (`wrangler.toml`): the lapse pass (tasks 5.1 and 5.2). It puts every
/// live record right with Paddle's state of the subscription, keeps a lapsed account's quota at
/// zero and its usage for the deletion log, and sends the warnings that are due. It is here
/// and not in `klenba-billing-cron` because it sets quotas, which that Worker's token cannot
/// do (D8). It runs an hour before that Worker's deletion pass, so that the last warning is
/// on record by the time the pass looks for it.
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    console_error_panic_hook::set_once();
    let services = match events::Services::from_env(&env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("the lapse pass did not start: {e}");
            return;
        }
    };
    match services.lapse().daily(now()).await {
        Ok(failures) if failures.is_empty() => console_log!("{}", lapse_pass_line(&failures)),
        Ok(failures) => console_error!("{}", lapse_pass_line(&failures)),
        Err(e) => console_error!("the lapse pass stopped: {e}"),
    }
}

/// What a pass did, for the log: the subscriptions that failed and why, and never a name or
/// an address. A pass that fails for one account has still done the rest.
fn lapse_pass_line(failures: &[(String, klenba_billing::Error)]) -> String {
    let mut line = format!("lapse pass: {} failed", failures.len());
    for (id, error) in failures {
        line.push_str(&format!("; {id} failed: {error}"));
    }
    line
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
    let now = now();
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

/// The pages that call this Worker live at klenba.app, so this is the one origin it answers.
const PAGE_ORIGIN: &str = "https://klenba.app";

/// What a request to choose another name carries.
#[derive(Deserialize)]
struct ChooseRequest {
    token: String,
    username: String,
}

#[derive(Deserialize)]
struct UsernameRequest {
    username: String,
}

#[derive(Deserialize)]
struct ReturnAsk {
    username: String,
}

#[derive(Deserialize)]
struct ReturnCheck {
    username: String,
    code: String,
}

#[derive(Deserialize)]
struct StatusRequest {
    transaction_id: String,
}

fn with_cors(mut response: Response) -> Result<Response> {
    let headers = response.headers_mut();
    headers.set("Access-Control-Allow-Origin", PAGE_ORIGIN)?;
    headers.set("Access-Control-Allow-Methods", "POST, OPTIONS")?;
    headers.set("Access-Control-Allow-Headers", "Content-Type")?;
    headers.set("Vary", "Origin")?;
    // Some answers carry a code that is shown once: nothing keeps a copy.
    headers.set("Cache-Control", "no-store")?;
    Ok(response)
}

fn reply(code: u16, body: &serde_json::Value) -> Result<Response> {
    with_cors(Response::from_json(body)?.with_status(code))
}

fn status(code: u16, status: &str) -> Result<Response> {
    reply(code, &serde_json::json!({ "status": status }))
}

/// The answer to what is not a POST: a preflight for the pages' origin, or a refusal.
fn not_a_post(req: &Request) -> Result<Option<Response>> {
    match req.method() {
        Method::Options => Ok(Some(with_cors(Response::empty()?.with_status(204))?)),
        Method::Post => Ok(None),
        _ => Ok(Some(Response::error("method not allowed", 405)?)),
    }
}

fn now() -> i64 {
    i64::try_from(Date::now().as_millis() / 1_000).unwrap_or(i64::MAX)
}

/// A customer whose name was taken after they paid chooses another, with the token in
/// their email (D15). The answers say what happened and nothing else.
async fn choose_name(mut req: Request, env: &Env) -> Result<Response> {
    if let Some(answer) = not_a_post(&req)? {
        return Ok(answer);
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
    match services
        .payment()
        .choose(&body.token, &body.username, now())
        .await
    {
        Ok(Chosen::Provisioned) => {
            // The code goes on the page once, as it does after paying; the mail has it too.
            let landing = services
                .returning()
                .landing_for_token(&body.token, now())
                .await;
            match landing {
                Ok(Landing::Code { code, expires_at }) => reply(
                    200,
                    &serde_json::json!({ "status": "provisioned", "code": code, "expires_at": expires_at }),
                ),
                Ok(_) => status(200, "provisioned"),
                Err(e) => {
                    console_error!("showing a chosen name's code failed: {e}");
                    status(200, "provisioned")
                }
            }
        }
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

/// The checkout page asks whether a name can be chosen, before the customer pays (D12). The
/// answer is a courtesy: a name taken in the minutes after is handled when the payment lands.
async fn username(mut req: Request, env: &Env) -> Result<Response> {
    if let Some(answer) = not_a_post(&req)? {
        return Ok(answer);
    }
    let Ok(body) = req.json::<UsernameRequest>().await else {
        return status(400, "invalid");
    };
    let services = match events::Services::from_env(env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("checking a name failed: {e}");
            return status(500, "error");
        }
    };
    match availability(&services.store, &services.api, &body.username).await {
        Ok(Availability::Free) => status(200, "free"),
        Ok(Availability::Taken) => status(200, "taken"),
        Ok(Availability::Invalid) => status(200, "invalid"),
        Err(e) => {
            console_error!("checking a name failed: {e}");
            status(500, "error")
        }
    }
}

/// "I'm returning" (D14): a code is sent to the address on a lapsed account. The answer is
/// the same for a lapsed account, an active one, a name nobody has, and a limit reached, so
/// the page cannot be used to find out who has lapsed; a code that could not be sent is
/// logged and answered the same.
async fn return_ask(mut req: Request, env: &Env) -> Result<Response> {
    if let Some(answer) = not_a_post(&req)? {
        return Ok(answer);
    }
    let Ok(body) = req.json::<ReturnAsk>().await else {
        return status(400, "invalid");
    };
    let services = match events::Services::from_env(env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("asking for a return code failed: {e}");
            return status(500, "error");
        }
    };
    match services.return_code().ask(&body.username, now()).await {
        Ok(Asked::Failed(e)) => console_error!("sending a return code failed: {e}"),
        Ok(Asked::Sent | Asked::NotEligible | Asked::Limited) => {}
        Err(e) => {
            console_error!("asking for a return code failed: {e}");
            return status(500, "error");
        }
    }
    status(200, "asked")
}

/// The code entered: the token the checkout carries, or a refusal that does not say whether
/// the code was wrong, old or spent.
async fn return_check(mut req: Request, env: &Env) -> Result<Response> {
    if let Some(answer) = not_a_post(&req)? {
        return Ok(answer);
    }
    let Ok(body) = req.json::<ReturnCheck>().await else {
        return status(400, "invalid");
    };
    let services = match events::Services::from_env(env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("checking a return code failed: {e}");
            return status(500, "error");
        }
    };
    match services
        .return_code()
        .check(&body.username, &body.code, now())
        .await
    {
        Ok(Checked::Verified(token)) => reply(
            200,
            &serde_json::json!({ "status": "verified", "token": token }),
        ),
        Ok(Checked::Refused) => status(403, "refused"),
        Err(e) => {
            console_error!("checking a return code failed: {e}");
            status(500, "error")
        }
    }
}

/// The page a customer returns to after paying asks what to show (D12): the invite code, once,
/// or that the payment is still being handled, or that the name was taken. The transaction's
/// ID travels in the body and never in an address, so no log or history keeps it.
async fn checkout_status(mut req: Request, env: &Env) -> Result<Response> {
    if let Some(answer) = not_a_post(&req)? {
        return Ok(answer);
    }
    let Ok(body) = req.json::<StatusRequest>().await else {
        return status(400, "invalid");
    };
    if !is_transaction_id(&body.transaction_id) {
        return status(400, "invalid");
    }
    let services = match events::Services::from_env(env) {
        Ok(services) => services,
        Err(e) => {
            console_error!("checking a payment's status failed: {e}");
            return status(500, "error");
        }
    };
    match services
        .returning()
        .landing(&body.transaction_id, now())
        .await
    {
        Ok(Landing::Pending) => status(200, "pending"),
        Ok(Landing::Code { code, expires_at }) => reply(
            200,
            &serde_json::json!({ "status": "code", "code": code, "expires_at": expires_at }),
        ),
        Ok(Landing::AlreadyShown) => status(200, "already_shown"),
        Ok(Landing::Expired) => status(200, "expired"),
        Ok(Landing::NameTaken { token }) => reply(
            200,
            &serde_json::json!({ "status": "name_taken", "token": token }),
        ),
        Ok(Landing::Returned) => status(200, "returned"),
        Err(e) => {
            console_error!("checking a payment's status failed: {e}");
            status(500, "error")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lapse_pass_line_names_the_subscriptions_that_failed_and_nothing_personal() {
        assert_eq!(lapse_pass_line(&[]), "lapse pass: 0 failed");
        let failed = [
            (
                "sub_1".to_owned(),
                klenba_billing::Error("sending mail failed: E_DAILY_LIMIT_EXCEEDED".into()),
            ),
            (
                "sub_2".to_owned(),
                klenba_billing::Error("the provider is down".into()),
            ),
        ];
        assert_eq!(
            lapse_pass_line(&failed),
            "lapse pass: 2 failed; sub_1 failed: sending mail failed: E_DAILY_LIMIT_EXCEEDED; \
             sub_2 failed: the provider is down"
        );
    }
}

#[cfg(feature = "test-routes")]
mod test_routes {
    use klenba_billing::cloudflare::{D1Codes, D1Names, D1Pickups, D1Store};
    use klenba_billing::testing::{
        codes_contract, names_contract, pickups_contract, store_contract,
    };
    use worker::{Env, Response, Result};

    /// The contracts' own D1 database, which no other test writes to: each contract starts
    /// from empty tables, while the webhook tests run beside them on `DB`.
    const CONTRACTS: &str = "CONTRACTS";

    /// Runs the record store's contract on D1: 200 when it holds, 500 with what failed
    /// otherwise.
    pub async fn store_contract(env: &Env) -> Result<Response> {
        let store = match D1Store::new(env, CONTRACTS) {
            Ok(store) => store,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match store_contract::run(&store).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }

    /// Runs the codes' contract on D1, as [`store_contract`] does the records'.
    pub async fn codes_contract(env: &Env) -> Result<Response> {
        let codes = match D1Codes::new(env, CONTRACTS) {
            Ok(codes) => codes,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match codes_contract::run(&codes).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }

    /// Runs the pickups' contract on D1.
    pub async fn pickups_contract(env: &Env) -> Result<Response> {
        let pickups = match D1Pickups::new(env, CONTRACTS) {
            Ok(pickups) => pickups,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match pickups_contract::run(&pickups).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }

    /// Runs the name requests' contract on D1.
    pub async fn names_contract(env: &Env) -> Result<Response> {
        let names = match D1Names::new(env, CONTRACTS) {
            Ok(names) => names,
            Err(e) => return Response::error(e.to_string(), 500),
        };
        match names_contract::run(&names).await {
            Ok(()) => Response::ok("holds"),
            Err(e) => Response::error(e, 500),
        }
    }
}
