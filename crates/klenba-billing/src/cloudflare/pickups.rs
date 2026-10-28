use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env};

use crate::record::Pickup;
use crate::traits::{Error, Pickups, Result};

/// The invites kept for pickup, in a D1 database (`migrations/0003_invite_pickups.sql`).
pub struct D1Pickups {
    db: D1Database,
}

impl D1Pickups {
    /// The database bound to the Worker as `binding`.
    pub fn new(env: &Env, binding: &str) -> Result<D1Pickups> {
        let db = env.d1(binding).map_err(failed)?;
        Ok(D1Pickups { db })
    }
}

fn failed(e: worker::Error) -> Error {
    Error(format!("the pickups could not be reached: {e}"))
}

fn number(n: i64) -> JsValue {
    // D1 numbers are JavaScript numbers: exact below 2^53, far above any value kept here.
    JsValue::from_f64(n as f64)
}

#[derive(Deserialize)]
struct Row {
    subscription_id: String,
    username: String,
    code: String,
    expires_at: i64,
    mailed_at: Option<i64>,
}

impl Pickups for D1Pickups {
    async fn get(&self, subscription_id: &str) -> Result<Option<Pickup>> {
        let row: Option<Row> = self
            .db
            .prepare(
                "SELECT subscription_id, username, code, expires_at, mailed_at \
                 FROM invite_pickups WHERE subscription_id = ?1",
            )
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        Ok(row.map(|row| Pickup {
            subscription_id: row.subscription_id,
            username: row.username,
            code: row.code,
            expires_at: row.expires_at,
            mailed_at: row.mailed_at,
        }))
    }

    async fn put(&self, pickup: &Pickup) -> Result<()> {
        self.db
            .prepare(
                "INSERT INTO invite_pickups (subscription_id, username, code, expires_at, \
                 mailed_at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT (subscription_id) DO UPDATE SET username = excluded.username, \
                 code = excluded.code, expires_at = excluded.expires_at, \
                 mailed_at = excluded.mailed_at",
            )
            .bind(&[
                JsValue::from_str(&pickup.subscription_id),
                JsValue::from_str(&pickup.username),
                JsValue::from_str(&pickup.code),
                number(pickup.expires_at),
                pickup.mailed_at.map_or(JsValue::NULL, number),
            ])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn claim_shown(&self, subscription_id: &str, at: i64) -> Result<bool> {
        // Only a pickup whose code has not been shown, and `changes` says whether this
        // call is the one that noted it. `put` does not name the column, so it keeps it.
        let result = self
            .db
            .prepare(
                "UPDATE invite_pickups SET shown_at = ?2 \
                 WHERE subscription_id = ?1 AND shown_at IS NULL",
            )
            .bind(&[JsValue::from_str(subscription_id), number(at)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        let changes = result
            .meta()
            .map_err(failed)?
            .and_then(|meta| meta.changes)
            .ok_or_else(|| Error("the pickups did not say whether a claim was kept".into()))?;
        Ok(changes > 0)
    }

    async fn claim_mailing(
        &self,
        subscription_id: &str,
        at: i64,
        stale_before: i64,
    ) -> Result<bool> {
        // As with an invite: the update takes the row only if the invite is not yet
        // mailed and no one is mailing it, and `changes` says whether this call is the one.
        let result = self
            .db
            .prepare(
                "UPDATE invite_pickups SET mailing_at = ?2 \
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
            .prepare("UPDATE invite_pickups SET mailing_at = NULL WHERE subscription_id = ?1")
            .bind(&[JsValue::from_str(subscription_id)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn forget_before(&self, before: i64) -> Result<()> {
        self.db
            .prepare("DELETE FROM invite_pickups WHERE expires_at < ?1")
            .bind(&[number(before)])
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }
}
