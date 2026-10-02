//! What both objects' storage shares: statements on the object's SQLite inside a call,
//! and reading rows by position.
//!
//! A Durable Object cannot run `BEGIN`, so a transaction here is a pass-through, and a
//! call is the unit of atomicity (`klenba_rules::store`, "Per transaction, or per
//! call"): [`crate::call::in_call`] runs each call inside `storage.transaction()`. A
//! transaction that wrote and was dropped without committing marks its call, which then
//! rolls back.

use std::sync::{Arc, Mutex, PoisonError};

use klenba_rules::store::{StoreError, StoreResult};
use worker::{SqlStorage, SqlStorageValue as V};

pub fn err(e: impl std::fmt::Display) -> StoreError {
    StoreError::new(e.to_string())
}

/// What the transactions of one call did.
#[derive(Default)]
pub struct CallState {
    /// A transaction wrote and was dropped without committing: roll the call back.
    pub abandoned: bool,
}

/// The object's SQLite, and the state of the call running on it.
#[derive(Clone)]
pub struct Sql {
    sql: SqlStorage,
    pub call: Arc<Mutex<CallState>>,
}

impl Sql {
    pub fn new(sql: SqlStorage) -> Sql {
        Sql {
            sql,
            call: Arc::default(),
        }
    }

    /// Runs each statement, outside any call: for the schema, when the object starts.
    pub fn apply(&self, statements: &[&str]) -> StoreResult<()> {
        for statement in statements {
            self.sql.exec(statement, None).map_err(err)?;
        }
        Ok(())
    }

    /// Brings the schema named `name` to its newest version: runs, in order, each of
    /// `migrations` after the last one recorded, recording each as it goes. Run when the
    /// object starts, before any await, so the statements and their records are written
    /// together. A database recorded at a version newer than `migrations` knows is an
    /// error: an older Worker must not use it.
    pub fn migrate(&self, name: &str, migrations: &[&[&str]]) -> StoreResult<()> {
        self.apply(&[
            "CREATE TABLE IF NOT EXISTS schema_versions (name TEXT PRIMARY KEY, \
             version INTEGER NOT NULL)",
        ])?;
        let recorded = usize::try_from(self.schema_version(name)?).map_err(err)?;
        if recorded > migrations.len() {
            return Err(err(format!(
                "the {name} schema is at version {recorded}, newer than this Worker's {}",
                migrations.len()
            )));
        }
        for (done, statements) in migrations.iter().enumerate().skip(recorded) {
            self.apply(statements)?;
            self.sql
                .exec(
                    "INSERT INTO schema_versions (name, version) VALUES (?, ?) \
                     ON CONFLICT (name) DO UPDATE SET version = excluded.version",
                    vec![text(name), int(done as u64 + 1)],
                )
                .map_err(err)?;
        }
        Ok(())
    }

    /// The version the schema named `name` is at: 0 before its first migration.
    pub fn schema_version(&self, name: &str) -> StoreResult<u64> {
        Ok(self
            .tx()
            .row(
                "SELECT version FROM schema_versions WHERE name = ?",
                vec![text(name)],
            )?
            .map(|r| r.uint(0))
            .transpose()?
            .unwrap_or(0))
    }

    /// Starts a call: nothing abandoned yet.
    pub fn start_call(&self) {
        *self.call.lock().unwrap_or_else(PoisonError::into_inner) = CallState::default();
    }

    pub fn abandoned(&self) -> bool {
        self.call
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .abandoned
    }

    pub fn tx(&self) -> SqlTx {
        SqlTx {
            sql: self.sql.clone(),
            call: self.call.clone(),
            wrote: false,
            committed: false,
        }
    }
}

/// A transaction: statements run as they come, and the call they are part of commits or
/// rolls back as a whole.
pub struct SqlTx {
    sql: SqlStorage,
    call: Arc<Mutex<CallState>>,
    wrote: bool,
    committed: bool,
}

impl Drop for SqlTx {
    fn drop(&mut self) {
        if self.wrote && !self.committed {
            self.call
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .abandoned = true;
        }
    }
}

impl SqlTx {
    pub fn rows(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<Vec<Row>> {
        let cursor = self.sql.exec(query, bindings).map_err(err)?;
        cursor.raw().map(|row| row.map(Row).map_err(err)).collect()
    }

    pub fn row(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<Option<Row>> {
        Ok(self.rows(query, bindings)?.into_iter().next())
    }

    pub fn write(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<()> {
        self.write_returning(query, bindings).map(drop)
    }

    /// A write, with the rows of its `RETURNING` clause, if it has one: how a caller
    /// learns what it changed.
    pub fn write_returning(&mut self, query: &str, bindings: Vec<V>) -> StoreResult<Vec<Row>> {
        self.wrote = true;
        self.rows(query, bindings)
    }

    /// Commits: the call keeps what this transaction wrote.
    pub fn commit(mut self) {
        self.committed = true;
    }
}

pub fn blob(bytes: &[u8]) -> V {
    V::Blob(bytes.to_vec())
}

/// An unsigned value as SQLite's signed integer: one past `i64::MAX` is kept as the
/// largest, never wrapped to a negative.
pub fn int(value: u64) -> V {
    V::Integer(i64::try_from(value).unwrap_or(i64::MAX))
}

pub fn text(value: &str) -> V {
    V::String(value.to_owned())
}

/// Reading one row's values by position.
pub struct Row(Vec<V>);

impl Row {
    fn value(&self, i: usize) -> StoreResult<&V> {
        self.0
            .get(i)
            .ok_or_else(|| err(format!("the row has no column {i}")))
    }

    pub fn bytes<const N: usize>(&self, i: usize) -> StoreResult<[u8; N]> {
        match self.value(i)? {
            V::Blob(b) => b
                .as_slice()
                .try_into()
                .map_err(|_| err(format!("column {i} is not {N} bytes"))),
            other => Err(err(format!("column {i} is {other:?}, not bytes"))),
        }
    }

    pub fn opt_bytes<const N: usize>(&self, i: usize) -> StoreResult<Option<[u8; N]>> {
        match self.value(i)? {
            V::Null => Ok(None),
            _ => self.bytes(i).map(Some),
        }
    }

    pub fn vec(&self, i: usize) -> StoreResult<Vec<u8>> {
        match self.value(i)? {
            V::Blob(b) => Ok(b.clone()),
            V::Null => Ok(Vec::new()),
            other => Err(err(format!("column {i} is {other:?}, not bytes"))),
        }
    }

    pub fn int(&self, i: usize) -> StoreResult<i64> {
        match self.value(i)? {
            V::Integer(n) => Ok(*n),
            V::Float(f) => Ok(*f as i64),
            V::Boolean(b) => Ok(i64::from(*b)),
            other => Err(err(format!("column {i} is {other:?}, not a number"))),
        }
    }

    pub fn opt_int(&self, i: usize) -> StoreResult<Option<i64>> {
        match self.value(i)? {
            V::Null => Ok(None),
            _ => self.int(i).map(Some),
        }
    }

    pub fn uint(&self, i: usize) -> StoreResult<u64> {
        u64::try_from(self.int(i)?).map_err(|_| err(format!("column {i} is negative")))
    }

    pub fn text(&self, i: usize) -> StoreResult<Option<String>> {
        match self.value(i)? {
            V::String(s) => Ok(Some(s.clone())),
            V::Null => Ok(None),
            other => Err(err(format!("column {i} is {other:?}, not text"))),
        }
    }

    pub fn string(&self, i: usize) -> StoreResult<String> {
        self.text(i)?
            .ok_or_else(|| err(format!("column {i} is null, not text")))
    }
}
