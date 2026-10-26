use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{D1Database, Env};

use crate::record::ReturnCode;
use crate::traits::{Codes, Error, Result};

/// The codes and the request counts in a D1 database (`migrations/0002_return_codes.sql`).
pub struct D1Codes {
    db: D1Database,
}

impl D1Codes {
    /// The database bound to the Worker as `binding`.
    pub fn new(env: &Env, binding: &str) -> Result<D1Codes> {
        let db = env.d1(binding).map_err(failed)?;
        Ok(D1Codes { db })
    }
}

fn failed(e: worker::Error) -> Error {
    Error(format!("the codes could not be reached: {e}"))
}

fn number(n: i64) -> JsValue {
    // D1 numbers are JavaScript numbers: exact below 2^53, far above any value kept here.
    JsValue::from_f64(n as f64)
}

fn optional(n: Option<i64>) -> JsValue {
    n.map_or(JsValue::NULL, number)
}

#[derive(Deserialize)]
struct Row {
    username: String,
    email: String,
    code: String,
    issued_at: i64,
    tries: i64,
    token: Option<String>,
    verified_at: Option<i64>,
}

impl Row {
    fn record(self) -> ReturnCode {
        ReturnCode {
            username: self.username,
            email: self.email,
            code: self.code,
            issued_at: self.issued_at,
            tries: u32::try_from(self.tries).unwrap_or(u32::MAX),
            token: self.token,
            verified_at: self.verified_at,
        }
    }
}

const COLUMNS: &str = "username, email, code, issued_at, tries, token, verified_at";

impl D1Codes {
    async fn run(&self, sql: &str, values: &[JsValue]) -> Result<()> {
        self.db
            .prepare(sql)
            .bind(values)
            .map_err(failed)?
            .run()
            .await
            .map_err(failed)?;
        Ok(())
    }
}

impl Codes for D1Codes {
    async fn get(&self, username: &str) -> Result<Option<ReturnCode>> {
        let row: Option<Row> = self
            .db
            .prepare(format!(
                "SELECT {COLUMNS} FROM return_codes WHERE username = ?1"
            ))
            .bind(&[JsValue::from_str(username)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        Ok(row.map(Row::record))
    }

    async fn put(&self, code: &ReturnCode) -> Result<()> {
        self.run(
            "INSERT INTO return_codes (username, email, code, issued_at, tries, token, \
             verified_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT (username) DO UPDATE SET email = excluded.email, \
             code = excluded.code, issued_at = excluded.issued_at, tries = excluded.tries, \
             token = excluded.token, verified_at = excluded.verified_at",
            &[
                JsValue::from_str(&code.username),
                JsValue::from_str(&code.email),
                JsValue::from_str(&code.code),
                number(code.issued_at),
                number(i64::from(code.tries)),
                code.token
                    .as_deref()
                    .map_or(JsValue::NULL, JsValue::from_str),
                optional(code.verified_at),
            ],
        )
        .await
    }

    async fn remove(&self, username: &str) -> Result<()> {
        self.run(
            "DELETE FROM return_codes WHERE username = ?1",
            &[JsValue::from_str(username)],
        )
        .await
    }

    async fn count_try(&self, username: &str) -> Result<Option<ReturnCode>> {
        // One statement, so tries made together are each counted.
        let row: Option<Row> = self
            .db
            .prepare(format!(
                "UPDATE return_codes SET tries = tries + 1 WHERE username = ?1 \
                 RETURNING {COLUMNS}"
            ))
            .bind(&[JsValue::from_str(username)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        Ok(row.map(Row::record))
    }

    async fn requests_since(&self, key: &str, since: i64) -> Result<u32> {
        #[derive(Deserialize)]
        struct Count {
            n: i64,
        }
        let row: Option<Count> = self
            .db
            .prepare("SELECT COUNT(*) AS n FROM return_requests WHERE key = ?1 AND at >= ?2")
            .bind(&[JsValue::from_str(key), number(since)])
            .map_err(failed)?
            .first(None)
            .await
            .map_err(failed)?;
        Ok(row.map_or(0, |c| u32::try_from(c.n).unwrap_or(u32::MAX)))
    }

    async fn note_request(&self, key: &str, at: i64) -> Result<()> {
        self.run(
            "INSERT INTO return_requests (key, at) VALUES (?1, ?2)",
            &[JsValue::from_str(key), number(at)],
        )
        .await
    }

    async fn forget(&self, requests_before: i64, codes_before: i64) -> Result<()> {
        self.run(
            "DELETE FROM return_requests WHERE at < ?1",
            &[number(requests_before)],
        )
        .await?;
        self.run(
            "DELETE FROM return_codes WHERE COALESCE(verified_at, issued_at) < ?1",
            &[number(codes_before)],
        )
        .await
    }
}
