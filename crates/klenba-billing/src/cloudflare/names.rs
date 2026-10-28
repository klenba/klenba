use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env};

use crate::record::NameRequest;
use crate::traits::{Error, NameRequests, Result};

/// The customers who paid and must choose another name, in a D1 database
/// (`migrations/0004_name_requests.sql`).
pub struct D1Names {
    db: D1Database,
}

impl D1Names {
    /// The database bound to the Worker as `binding`.
    pub fn new(env: &Env, binding: &str) -> Result<D1Names> {
        let db = env.d1(binding).map_err(failed)?;
        Ok(D1Names { db })
    }
}

fn failed(e: worker::Error) -> Error {
    Error(format!("the name requests could not be reached: {e}"))
}

fn number(n: i64) -> JsValue {
    // D1 numbers are JavaScript numbers: exact below 2^53, far above any value kept here.
    JsValue::from_f64(n as f64)
}

#[derive(Deserialize)]
struct Row {
    subscription_id: String,
    email: String,
    token: String,
    created_at: i64,
    mailed_at: Option<i64>,
}

impl Row {
    fn request(self) -> NameRequest {
        NameRequest {
            subscription_id: self.subscription_id,
            email: self.email,
            token: self.token,
            created_at: self.created_at,
            mailed_at: self.mailed_at,
        }
    }
}

const COLUMNS: &str = "subscription_id, email, token, created_at, mailed_at";

impl D1Names {
    async fn one(&self, column: &str, value: &str) -> Result<Option<NameRequest>> {
        let row: Option<Row> = self
            .db
            .prepare(format!(
                "SELECT {COLUMNS} FROM name_requests WHERE {column} = ?1"
            ))
            .bind(&[JsValue::from_str(value)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        Ok(row.map(Row::request))
    }
}

impl NameRequests for D1Names {
    async fn get(&self, subscription_id: &str) -> Result<Option<NameRequest>> {
        self.one("subscription_id", subscription_id).await
    }

    async fn by_token(&self, token: &str) -> Result<Option<NameRequest>> {
        self.one("token", token).await
    }

    async fn claim(&self, request: &NameRequest) -> Result<bool> {
        // `OR IGNORE`: a subscription that has a request is not an error, and `changes`
        // says whether this insert is the one that made it.
        let result = self
            .db
            .prepare(
                "INSERT OR IGNORE INTO name_requests (subscription_id, email, token, \
                 created_at, mailed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .bind(&[
                JsValue::from_str(&request.subscription_id),
                JsValue::from_str(&request.email),
                JsValue::from_str(&request.token),
                number(request.created_at),
                request.mailed_at.map_or(JsValue::NULL, number),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the requests did not say whether a claim was kept".into()))?;
        Ok(changes > 0)
    }

    async fn mark_mailed(&self, subscription_id: &str, at: i64) -> Result<()> {
        self.db
            .prepare("UPDATE name_requests SET mailed_at = ?2 WHERE subscription_id = ?1")
            .bind(&[JsValue::from_str(subscription_id), number(at)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn claim_mailing(
        &self,
        subscription_id: &str,
        at: i64,
        stale_before: i64,
    ) -> Result<bool> {
        // As with an invite: the update takes the row only if the link is not yet
        // mailed and no one is mailing it, and `changes` says whether this call is the one.
        let result = self
            .db
            .prepare(
                "UPDATE name_requests SET mailing_at = ?2 \
                 WHERE subscription_id = ?1 AND mailed_at IS NULL \
                 AND (mailing_at IS NULL OR mailing_at < ?3)",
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
            .ok_or_else(|| Error("the records did not say whether a mailing was claimed".into()))?;
        Ok(changes > 0)
    }

    async fn release_mailing(&self, subscription_id: &str) -> Result<()> {
        self.db
            .prepare("UPDATE name_requests SET mailing_at = NULL WHERE subscription_id = ?1")
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }
}
