//! What a verified Paddle event does: the services the rules need, built from the Worker's
//! settings and secrets, and the rules run on the event's subscription. The state is always
//! asked of Paddle (D3), so an event is only a reason to look.

use klenba_billing::checkout::Return;
use klenba_billing::cloudflare::{D1Codes, D1Names, D1Pickups, D1Store, FetchHttp};
use klenba_billing::http::AdminClient;
use klenba_billing::lapse::Lapse;
use klenba_billing::paddle::{PaddleClient, Prices, parse_event};
use klenba_billing::payments::{FirstPayment, Outcome};
use klenba_billing::returning::{Returning, System};
use klenba_billing::{Error, Result, Store};
use worker::{Date, Env, console_log};

use crate::mailer::EmailMailer;

/// Everything the rules are written against, for one request.
pub struct Services {
    pub paddle: PaddleClient<FetchHttp>,
    pub api: AdminClient<FetchHttp>,
    pub store: D1Store,
    pub pickups: D1Pickups,
    pub names: D1Names,
    pub codes: D1Codes,
    pub mailer: EmailMailer,
    pub random: System,
}

fn setting(env: &Env, name: &str) -> Result<String> {
    env.var(name)
        .ok()
        .map(|v| v.to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error(format!("{name} is not set")))
}

fn secret(env: &Env, name: &str) -> Result<String> {
    env.secret(name)
        .ok()
        .map(|v| v.to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error(format!("{name} is not set")))
}

impl Services {
    pub fn from_env(env: &Env) -> Result<Services> {
        let prices = Prices::parse(&setting(env, "PADDLE_PRICES")?)?;
        let paddle = FetchHttp::new(
            &setting(env, "PADDLE_API_URL")?,
            &secret(env, "PADDLE_API_KEY")?,
        );
        let api = FetchHttp::new(
            &setting(env, "KLENBA_API_URL")?,
            &secret(env, "KLENBA_PROVISIONING_TOKEN")?,
        );
        Ok(Services {
            paddle: PaddleClient::new(paddle, prices),
            api: AdminClient::new(api),
            store: D1Store::new(env, "DB")?,
            pickups: D1Pickups::new(env, "DB")?,
            names: D1Names::new(env, "DB")?,
            codes: D1Codes::new(env, "DB")?,
            mailer: EmailMailer::from_env(env),
            random: System,
        })
    }

    pub fn payment(
        &self,
    ) -> FirstPayment<
        '_,
        PaddleClient<FetchHttp>,
        AdminClient<FetchHttp>,
        D1Store,
        D1Pickups,
        D1Names,
        EmailMailer,
        System,
        D1Codes,
    > {
        FirstPayment {
            provider: &self.paddle,
            api: &self.api,
            store: &self.store,
            pickups: &self.pickups,
            names: &self.names,
            mailer: &self.mailer,
            random: &self.random,
            codes: &self.codes,
        }
    }

    /// The page a customer returns to after paying.
    pub fn returning(&self) -> Return<'_, PaddleClient<FetchHttp>, D1Pickups, D1Names, D1Store> {
        Return {
            transactions: &self.paddle,
            pickups: &self.pickups,
            names: &self.names,
            store: &self.store,
        }
    }

    /// The codes a returning customer is sent and enters (D14).
    pub fn return_code(&self) -> Returning<'_, D1Codes, D1Store, EmailMailer, System> {
        Returning {
            codes: &self.codes,
            store: &self.store,
            mailer: &self.mailer,
            random: &self.random,
        }
    }

    pub fn lapse(
        &self,
    ) -> Lapse<'_, PaddleClient<FetchHttp>, AdminClient<FetchHttp>, EmailMailer, D1Store> {
        Lapse {
            provider: &self.paddle,
            api: &self.api,
            mailer: &self.mailer,
            store: &self.store,
        }
    }
}

/// Acts on a verified event at `now`. `Err` is for Paddle to retry; an event about no
/// subscription, or one that needs nothing, is `Ok`.
pub async fn handle(env: &Env, body: &[u8], now: i64) -> Result<()> {
    let event = parse_event(body)?;
    let Some(subscription_id) = event.subscription_id.as_deref() else {
        console_log!(
            "event {} ({}) is about no subscription",
            event.id,
            event.kind
        );
        return Ok(());
    };
    let began = Date::now().as_millis();
    // A delivery that Paddle gives up on is cut off before it finishes, so only a line
    // written on arrival shows that it came; its time is the gap to the next line.
    console_log!(
        "event {} ({}) on {subscription_id}: started",
        event.id,
        event.kind
    );
    let services = Services::from_env(env)?;
    // Read before the payment is handled: a record that is not there yet is made by this event.
    let first = services.store.get(subscription_id).await?.is_none();
    let outcome = services.payment().handle(subscription_id, now).await?;
    // The IDs, the outcome and how long it took (Paddle gives an endpoint five seconds):
    // never an address, a name or a code.
    console_log!(
        "event {} ({}) on {subscription_id}: {outcome:?} in {} ms",
        event.id,
        event.kind,
        Date::now().as_millis() - began
    );
    // A record made by this very event has the provider's state of a moment ago, and its
    // invite carries the plan's quota, so there is nothing to put right; reading both
    // servers again made the first delivery of a purchase run past Paddle's five seconds.
    // A change after that arrives as an event of its own, and the daily pass puts it right.
    let just_made = first && matches!(outcome, Outcome::Provisioned | Outcome::Returned);
    if !just_made && services.store.get(subscription_id).await?.is_some() {
        services.lapse().reconcile(subscription_id, now).await?;
    }
    console_log!(
        "event {} ({}) on {subscription_id}: finished in {} ms",
        event.id,
        event.kind,
        Date::now().as_millis() - began
    );
    Ok(())
}
