use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env};

use crate::plan::{Period, Plan};
use crate::record::{DeletionEntry, Subscription};
use crate::traits::{Error, Notice, Result, Store};

/// The records in a D1 database (`migrations/`).
pub struct D1Store {
    db: D1Database,
}

impl D1Store {
    /// The database bound to the Worker as `binding`.
    pub fn new(env: &Env, binding: &str) -> Result<D1Store> {
        let db = env.d1(binding).map_err(failed)?;
        Ok(D1Store { db })
    }
}

fn failed(e: worker::Error) -> Error {
    Error(format!("the records could not be reached: {e}"))
}

fn number(n: i64) -> JsValue {
    // D1 numbers are JavaScript numbers: exact below 2^53, far above any value kept here.
    JsValue::from_f64(n as f64)
}

fn optional(n: Option<i64>) -> JsValue {
    n.map_or(JsValue::NULL, number)
}

/// A row of `subscriptions`, as D1 hands it over.
#[derive(Deserialize)]
struct Row {
    subscription_id: String,
    username: String,
    email: String,
    plan: String,
    period: String,
    lapsed_at: Option<i64>,
    lapse_warned_at: Option<i64>,
    final_warned_at: Option<i64>,
    last_usage_bytes: i64,
    deleted_at: Option<i64>,
    attached_at: Option<i64>,
}

impl Row {
    fn record(self) -> Result<Subscription> {
        let unknown =
            |what: &str, text: &str| Error(format!("a record holds an unknown {what}: {text}"));
        Ok(Subscription {
            plan: Plan::parse(&self.plan).ok_or_else(|| unknown("plan", &self.plan))?,
            period: Period::parse(&self.period).ok_or_else(|| unknown("period", &self.period))?,
            subscription_id: self.subscription_id,
            username: self.username,
            email: self.email,
            lapsed_at: self.lapsed_at,
            lapse_warned_at: self.lapse_warned_at,
            final_warned_at: self.final_warned_at,
            last_usage_bytes: u64::try_from(self.last_usage_bytes).unwrap_or(0),
            deleted_at: self.deleted_at,
            attached_at: self.attached_at,
        })
    }
}

const COLUMNS: &str = "subscription_id, username, email, plan, period, lapsed_at, \
                       lapse_warned_at, final_warned_at, last_usage_bytes, deleted_at, attached_at";

/// The column that holds when a notice was sent.
fn column(notice: Notice) -> &'static str {
    match notice {
        Notice::LapseBegan => "lapse_warned_at",
        Notice::FinalWarning => "final_warned_at",
    }
}

impl Store for D1Store {
    async fn live_by_username(&self, username: &str) -> Result<Option<Subscription>> {
        let row: Option<Row> = self
            .db
            .prepare(format!(
                "SELECT {COLUMNS} FROM subscriptions WHERE username = ?1 AND deleted_at IS NULL"
            ))
            .bind(&[JsValue::from_str(username)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        row.map(Row::record).transpose()
    }

    async fn get(&self, subscription_id: &str) -> Result<Option<Subscription>> {
        let row: Option<Row> = self
            .db
            .prepare(format!(
                "SELECT {COLUMNS} FROM subscriptions WHERE subscription_id = ?1"
            ))
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        row.map(Row::record).transpose()
    }

    async fn claim(&self, record: &Subscription) -> Result<bool> {
        let usage = i64::try_from(record.last_usage_bytes).unwrap_or(i64::MAX);
        // `OR IGNORE`: a subscription ID or a live username that is held is not an error,
        // and `changes` says whether this insert is the one that took it.
        let result = self
            .db
            .prepare(
                "INSERT OR IGNORE INTO subscriptions (subscription_id, username, email, plan, \
                 period, lapsed_at, lapse_warned_at, final_warned_at, last_usage_bytes, \
                 deleted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .bind(&[
                JsValue::from_str(&record.subscription_id),
                JsValue::from_str(&record.username),
                JsValue::from_str(&record.email),
                JsValue::from_str(record.plan.as_str()),
                JsValue::from_str(record.period.as_str()),
                optional(record.lapsed_at),
                optional(record.lapse_warned_at),
                optional(record.final_warned_at),
                number(usage),
                optional(record.deleted_at),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the records did not say whether a claim was kept".into()))?;
        Ok(changes > 0)
    }

    async fn release(&self, subscription_id: &str) -> Result<()> {
        self.db
            .prepare("DELETE FROM subscriptions WHERE subscription_id = ?1")
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn attach(&self, old_id: &str, new: &Subscription, at: i64) -> Result<bool> {
        // One statement, so that it is all or nothing. The guard on the new ID is there because
        // changing a key to one that exists is an error, not no change.
        let result = self
            .db
            .prepare(
                "UPDATE subscriptions SET subscription_id = ?2, email = ?3, plan = ?4, \
                 period = ?5, lapsed_at = NULL, lapse_warned_at = NULL, final_warned_at = NULL, \
                 inviting_at = NULL, attached_at = ?6 \
                 WHERE subscription_id = ?1 AND username = ?7 AND deleted_at IS NULL \
                 AND lapsed_at IS NOT NULL \
                 AND NOT EXISTS (SELECT 1 FROM subscriptions WHERE subscription_id = ?2)",
            )
            .bind(&[
                JsValue::from_str(old_id),
                JsValue::from_str(&new.subscription_id),
                JsValue::from_str(&new.email),
                JsValue::from_str(new.plan.as_str()),
                JsValue::from_str(new.period.as_str()),
                number(at),
                JsValue::from_str(&new.username),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the records did not say whether an attach was kept".into()))?;
        Ok(changes > 0)
    }

    async fn put(&self, record: &Subscription) -> Result<()> {
        let usage = i64::try_from(record.last_usage_bytes).unwrap_or(i64::MAX);
        // The notice times are not in the update: only the claims below change them.
        self.db
            .prepare(
                "INSERT INTO subscriptions (subscription_id, username, email, plan, period, \
                 lapsed_at, lapse_warned_at, final_warned_at, last_usage_bytes, deleted_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT (subscription_id) DO UPDATE SET username = excluded.username, \
                 email = excluded.email, plan = excluded.plan, period = excluded.period, \
                 lapsed_at = excluded.lapsed_at, \
                 last_usage_bytes = excluded.last_usage_bytes, deleted_at = excluded.deleted_at",
            )
            .bind(&[
                JsValue::from_str(&record.subscription_id),
                JsValue::from_str(&record.username),
                JsValue::from_str(&record.email),
                JsValue::from_str(record.plan.as_str()),
                JsValue::from_str(record.period.as_str()),
                optional(record.lapsed_at),
                optional(record.lapse_warned_at),
                optional(record.final_warned_at),
                number(usage),
                optional(record.deleted_at),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn claim_invite(
        &self,
        subscription_id: &str,
        at: i64,
        stale_before: i64,
    ) -> Result<bool> {
        // As with a notice: the update takes the row only if no one is making the invite,
        // and `changes` says whether this call is the one that is.
        let result = self
            .db
            .prepare(
                "UPDATE subscriptions SET inviting_at = ?2 \
                 WHERE subscription_id = ?1 AND (inviting_at IS NULL OR inviting_at < ?3)",
            )
            .bind(&[
                JsValue::from_str(subscription_id),
                number(at),
                number(stale_before),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the records did not say whether an invite was claimed".into()))?;
        Ok(changes > 0)
    }

    async fn release_invite(&self, subscription_id: &str) -> Result<()> {
        self.db
            .prepare("UPDATE subscriptions SET inviting_at = NULL WHERE subscription_id = ?1")
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn claim_notice(&self, subscription_id: &str, notice: Notice, at: i64) -> Result<bool> {
        let column = column(notice);
        // The update takes only a row whose notice is not yet noted, and `changes` says
        // whether this call is the one that noted it.
        let result = self
            .db
            .prepare(format!(
                "UPDATE subscriptions SET {column} = ?2 \
                 WHERE subscription_id = ?1 AND {column} IS NULL"
            ))
            .bind(&[JsValue::from_str(subscription_id), number(at)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the records did not say whether a notice was claimed".into()))?;
        Ok(changes > 0)
    }

    async fn release_notice(&self, subscription_id: &str, notice: Notice, at: i64) -> Result<()> {
        let column = column(notice);
        self.db
            .prepare(format!(
                "UPDATE subscriptions SET {column} = NULL \
                 WHERE subscription_id = ?1 AND {column} = ?2"
            ))
            .bind(&[JsValue::from_str(subscription_id), number(at)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn clear_notices(&self, subscription_id: &str) -> Result<()> {
        self.db
            .prepare(
                "UPDATE subscriptions SET lapse_warned_at = NULL, final_warned_at = NULL \
                 WHERE subscription_id = ?1",
            )
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn all(&self) -> Result<Vec<Subscription>> {
        let result = self
            .db
            .prepare(format!(
                "SELECT {COLUMNS} FROM subscriptions ORDER BY subscription_id"
            ))
            .all()
            .await
            .map_err(failed)?;
        result
            .results::<Row>()
            .map_err(failed)?
            .into_iter()
            .map(Row::record)
            .collect()
    }

    async fn log_deletion(&self, entry: &DeletionEntry) -> Result<()> {
        let usage = i64::try_from(entry.usage_bytes).unwrap_or(i64::MAX);
        self.db
            .prepare(
                "INSERT INTO deletion_log (username, subscription_id, deleted_at, usage_bytes, \
                 plan) VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .bind(&[
                JsValue::from_str(&entry.username),
                JsValue::from_str(&entry.subscription_id),
                number(entry.deleted_at),
                number(usage),
                JsValue::from_str(entry.plan.as_str()),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }
}
