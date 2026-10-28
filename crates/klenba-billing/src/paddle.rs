//! Paddle's side: what its API and its events say, read into the service's own terms
//! (the `hosted-billing` spec; D3: the provider is the truth, so each event is only a
//! reason to ask it again). Nothing here sends a request itself: [`PaddleClient`] is given
//! an [`Http`] that holds Paddle's address and the API key, as the admin client is given
//! the server's, so the key cannot reach an error or a log.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::http::{Http, Response};
use crate::plan::{Period, Plan};
use crate::traits::{Checkout, Error, Provider, ProviderSub, Result, Status, Transactions};

/// Which price is which plan, in the form the Worker's `PADDLE_PRICES` setting has:
/// `{"pri_…": "gb500:monthly", …}`. Sandbox and live have different IDs, so this is
/// configuration and not code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prices(BTreeMap<String, (Plan, Period)>);

impl Prices {
    pub fn parse(json: &str) -> Result<Prices> {
        let raw: BTreeMap<String, String> = serde_json::from_str(json)
            .map_err(|_| Error("the price list is not a JSON object of strings".into()))?;
        let mut prices = BTreeMap::new();
        for (id, name) in raw {
            let bad = || Error(format!("the price {id} is named {name:?}, not plan:period"));
            let (plan, period) = name.split_once(':').ok_or_else(bad)?;
            let plan = Plan::parse(plan).ok_or_else(bad)?;
            let period = Period::parse(period).ok_or_else(bad)?;
            prices.insert(id, (plan, period));
        }
        Ok(Prices(prices))
    }

    pub fn lookup(&self, price_id: &str) -> Option<(Plan, Period)> {
        self.0.get(price_id).copied()
    }
}

/// What a webhook says happened: the event's own ID, its kind, and the subscription it is
/// about, if any. Everything else in it is ignored: the state is asked of Paddle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub kind: String,
    pub subscription_id: Option<String>,
}

pub fn parse_event(body: &[u8]) -> Result<Event> {
    #[derive(Deserialize)]
    struct Envelope {
        event_id: String,
        event_type: String,
        data: serde_json::Value,
    }
    let envelope: Envelope = serde_json::from_slice(body)
        .map_err(|_| Error("an event that is not Paddle's envelope".into()))?;
    // A subscription event's data is the subscription; a transaction's names its own.
    let subscription_id = if envelope.event_type.starts_with("subscription.") {
        envelope.data.get("id")
    } else {
        envelope.data.get("subscription_id")
    }
    .and_then(|v| v.as_str())
    .filter(|id| is_paddle_id(id, "sub_"))
    .map(str::to_owned);
    Ok(Event {
        id: envelope.event_id,
        kind: envelope.event_type,
        subscription_id,
    })
}

/// Whether `id` has the form of a Paddle transaction ID, for a caller to refuse what is not
/// before it asks Paddle anything.
pub fn is_transaction_id(id: &str) -> bool {
    is_paddle_id(id, "txn_")
}

/// An ID Paddle made: its prefix, then lowercase letters and digits. Checked before it is
/// put in a path.
fn is_paddle_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

pub struct PaddleClient<H> {
    pub http: H,
    pub prices: Prices,
}

impl<H: Http> PaddleClient<H> {
    pub fn new(http: H, prices: Prices) -> PaddleClient<H> {
        PaddleClient { http, prices }
    }

    async fn get(&self, path: &str) -> Result<serde_json::Value> {
        let Response { status, body } = self.http.send("GET", path, None).await?;
        if !(200..300).contains(&status) {
            return Err(Error(format!("GET {path} answered {status}")));
        }
        let mut answer: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| Error(format!("GET {path}: an answer that is not JSON")))?;
        match answer.get_mut("data") {
            Some(data) => Ok(data.take()),
            None => Err(Error(format!("GET {path}: an answer without data"))),
        }
    }

    async fn subscription_json(&self, subscription_id: &str) -> Result<serde_json::Value> {
        if !is_paddle_id(subscription_id, "sub_") {
            return Err(Error("not a Paddle subscription ID".into()));
        }
        self.get(&format!("/subscriptions/{subscription_id}")).await
    }
}

impl<H: Http> Provider for PaddleClient<H> {
    async fn subscription(&self, subscription_id: &str) -> Result<ProviderSub> {
        let sub = self.subscription_json(subscription_id).await?;
        let (plan, period) = self.plan_of(&sub)?;
        Ok(ProviderSub {
            plan,
            period,
            status: status_of(&sub)?,
        })
    }

    async fn checkout(&self, subscription_id: &str) -> Result<Checkout> {
        let sub = self.subscription_json(subscription_id).await?;
        let customer_id = text(&sub, "customer_id")
            .filter(|id| is_paddle_id(id, "ctm_"))
            .ok_or_else(|| Error("a subscription without a customer".into()))?;
        let customer = self.get(&format!("/customers/{customer_id}")).await?;
        let email = text(&customer, "email")
            .ok_or_else(|| Error("a customer without an address".into()))?;
        let custom = |key: &str| {
            sub.get("custom_data")
                .and_then(|data| text(data, key))
                .map(str::to_owned)
        };
        Ok(Checkout {
            email: email.to_owned(),
            username: custom("username"),
            return_token: custom("return_token"),
        })
    }
}

impl<H: Http> Transactions for PaddleClient<H> {
    async fn subscription_of(&self, transaction_id: &str) -> Result<Option<String>> {
        if !is_paddle_id(transaction_id, "txn_") {
            return Err(Error("not a Paddle transaction ID".into()));
        }
        let transaction = self.get(&format!("/transactions/{transaction_id}")).await?;
        Ok(text(&transaction, "subscription_id")
            .filter(|id| is_paddle_id(id, "sub_"))
            .map(str::to_owned))
    }
}

impl<H: Http> PaddleClient<H> {
    /// The plan of the subscription's item that is still billed. A price this service does
    /// not know is an error, never a guess: a wrong plan would set a wrong quota.
    fn plan_of(&self, sub: &serde_json::Value) -> Result<(Plan, Period)> {
        let items = sub
            .get("items")
            .and_then(|i| i.as_array())
            .ok_or_else(|| Error("a subscription without items".into()))?;
        let live: Vec<&serde_json::Value> = items
            .iter()
            .filter(|item| matches!(text(item, "status"), Some("active" | "trialing") | None))
            .collect();
        let [item] = live.as_slice() else {
            return Err(Error(format!(
                "a subscription with {} billed items, not one",
                live.len()
            )));
        };
        let price = item
            .get("price")
            .and_then(|p| text(p, "id"))
            .ok_or_else(|| Error("an item without a price".into()))?;
        self.prices.lookup(price).ok_or_else(|| {
            Error(format!(
                "a subscription for the price {price}, which is not one of ours"
            ))
        })
    }
}

fn text<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(|v| v.as_str())
}

/// Paddle's status, as the service's.
///
/// - `active`: paid, unless a cancellation is scheduled for the end of the paid term, which
///   is `Cancelled` with a time still ahead (the lapse waits for it).
/// - `past_due`: a charge failed and Paddle is retrying: not a lapse (D5). When it stops
///   it cancels the subscription.
/// - `canceled`: at the time Paddle gives.
/// - `paused`: not paying, so a lapse; this service does not offer pausing.
fn status_of(sub: &serde_json::Value) -> Result<Status> {
    let when = |key: &str| -> Result<i64> {
        text(sub, key)
            .and_then(parse_time)
            .ok_or_else(|| Error(format!("a subscription without a usable {key}")))
    };
    match text(sub, "status") {
        Some("active" | "trialing") => {
            let scheduled = sub.get("scheduled_change").filter(|c| !c.is_null());
            match scheduled.and_then(|c| text(c, "action")) {
                Some("cancel" | "pause") => {
                    let at = scheduled
                        .and_then(|c| text(c, "effective_at"))
                        .and_then(parse_time)
                        .ok_or_else(|| Error("a scheduled change without a time".into()))?;
                    Ok(Status::Cancelled { effective_at: at })
                }
                _ => Ok(Status::Active),
            }
        }
        Some("past_due") => Ok(Status::Retrying),
        Some("canceled") => Ok(Status::Cancelled {
            effective_at: when("canceled_at")?,
        }),
        Some("paused") => Ok(Status::Cancelled {
            effective_at: when("paused_at")?,
        }),
        other => Err(Error(format!("a subscription status {other:?} not known"))),
    }
}

/// An RFC 3339 time as Paddle writes them, `2024-03-01T12:34:56.789Z`, to unix seconds.
/// The fraction is dropped; an offset is applied.
pub fn parse_time(text: &str) -> Option<i64> {
    let (date, time) = text.split_once(['T', 't', ' '])?;
    let mut d = date.splitn(3, '-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let split = time.find(['Z', 'z', '+', '-']);
    let (clock, zone) = match split {
        Some(at) => time.split_at(at),
        None => (time, ""),
    };
    let mut t = clock.splitn(3, ':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.split('.').next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let offset = match zone {
        "Z" | "z" | "" => 0,
        zone => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (h, m) = zone[1..].split_once(':')?;
            sign * (h.parse::<i64>().ok()? * 3_600 + m.parse::<i64>().ok()? * 60)
        }
    };

    // Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm), the inverse of
    // `mail::utc_date`.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset)
}

#[cfg(test)]
mod tests;
