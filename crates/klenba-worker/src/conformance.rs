//! Test-only routes, built with the `conformance` feature: klenba-rules' namespace and
//! accounts cases run inside the Worker, and calls the rollback tests need. Never
//! deployed.

use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId, UserId};
use klenba_rules::conformance::{FreshNamespace, accounts, namespace};
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::store::{
    AccountStore, AccountTx, EntryRow, InviteRow, NamespaceStore, NamespaceTx,
};
use serde::Deserialize;
use worker::{Env, Method, Request, Response, Result, State};

use crate::account_store::DoAccountStore;
use crate::call::in_call;
use crate::sql::Sql;
use crate::storage::DoStore;
use crate::stubs::AccountsStub;
use crate::wire::internal;

/// The object is the namespace, so a case's one namespace is whichever ID it asks for.
impl FreshNamespace for DoStore {
    async fn fresh_namespace(&self, n: u8) -> NamespaceId {
        NamespaceId::from_bytes([n; 16])
    }
}

/// Runs the namespace case `name` against this object's storage: 200 when it passes. A
/// failing case panics, which fails the request, and the panic hook logs why.
#[allow(clippy::panic)]
pub async fn run_case(store: DoStore, name: &str) -> Result<Response> {
    macro_rules! cases {
        ($($case:ident),* $(,)?) => {
            match name {
                $(stringify!($case) => namespace::$case(store).await,)*
                // Shows that a failing case is reported as one.
                "always_fails" => panic!("this case always fails"),
                _ => return Response::error(format!("no case named {name}"), 404),
            }
        };
    }
    cases!(
        an_empty_namespace_reads_empty,
        entries_revisions_and_chunks,
        batched_reads,
        operations_and_revisions,
        revision_conflicts,
        tree_rules,
        the_root_cannot_be_created,
        commit_limits,
        a_move_without_its_revision_is_an_error,
        chunk_references,
        one_conflict_does_not_sink_the_batch,
        edit_beats_delete,
        changes_feed,
        revision_feed,
        recording_chunks,
        cleanup_of_uncommitted_chunks,
        sweeping_leftovers,
        purging_empties_a_namespace,
    );
    Response::ok("passed")
}

/// Schema versions on this new object: the namespace and upkeep schemas are recorded at
/// their newest versions; a schema's migrations run once each, in order; and a database
/// recorded newer than the Worker knows is refused.
#[allow(clippy::panic)]
pub fn schema(sql: &Sql) -> Result<Response> {
    let check = |ok: bool, what: &str| {
        if !ok {
            panic!("schema: {what}");
        }
    };
    let version = |name: &str| sql.schema_version(name).unwrap_or(u64::MAX);
    check(
        version("namespace") == crate::storage::MIGRATIONS.len() as u64,
        "the namespace schema is recorded at its newest version",
    );
    check(
        version("upkeep") == crate::upkeep::MIGRATIONS.len() as u64,
        "the upkeep schema is recorded at its newest version",
    );
    // Without IF NOT EXISTS, a migration run twice fails.
    let first: &[&str] = &["CREATE TABLE probe_one (x INTEGER)"];
    let second: &[&str] = &["CREATE TABLE probe_two (x INTEGER)"];
    check(
        sql.migrate("probe", &[first]).is_ok(),
        "the first migration",
    );
    check(version("probe") == 1, "version 1 recorded");
    check(
        sql.migrate("probe", &[first]).is_ok(),
        "a second apply at the same version is a no-op",
    );
    check(
        sql.migrate("probe", &[first, second]).is_ok(),
        "only the new migration runs",
    );
    check(version("probe") == 2, "version 2 recorded");
    check(
        sql.migrate("probe", &[first]).is_err(),
        "a database newer than the Worker is refused",
    );
    Response::ok("passed")
}

/// Runs the accounts case `name` against this object's storage, as [`run_case`] does for
/// namespaces. The 3 cases left out need threads, or a dropped write rolled back within
/// one call; `tests/workerd.rs` checks the same between calls.
pub async fn run_accounts_case(store: DoAccountStore, name: &str) -> Result<Response> {
    macro_rules! cases {
        ($($case:ident),* $(,)?) => {
            match name {
                $(stringify!($case) => accounts::$case(store).await,)*
                _ => return Response::error(format!("no case named {name}"), 404),
            }
        };
    }
    cases!(
        reachable,
        invites_and_users,
        an_invite_gives_its_user_the_quota,
        devices,
        namespaces_and_mounts,
        owners_and_their_quota,
        a_signed_in_device_brings_its_mounts,
        failed_sign_ins_are_kept_per_key,
        ten_failed_sign_ins_throttle_until_the_window_passes,
        a_username_no_account_could_have_is_never_stored,
        prelogin_looks_the_same_for_real_and_unknown_users,
        signup_checks_the_bundle_against_the_invite,
        password_and_recovery_key_changes,
        recovery_bundle_and_recover,
        revoked_devices_and_disabled_users,
        deleting_a_user_removes_what_is_theirs,
    );
    Response::ok("passed")
}

/// A call that writes, then: `fail` answers an error with its transaction open, and
/// `abandon` drops the transaction uncommitted, so either rolls back; `commit_then_fail`
/// commits, then answers an error, and keeps its write.
pub async fn rollback(
    state: &State,
    store: &DoStore,
    id: NamespaceId,
    how: &str,
) -> Result<Response> {
    let Some(then) = Then::named(how) else {
        return Response::error("not found", 404);
    };
    answer(in_call(state, &store.0, write_then(store.clone(), id, then)).await?)
}

/// The same for the Accounts object: the call writes an invite.
pub async fn accounts_rollback(
    state: &State,
    store: &DoAccountStore,
    how: &str,
) -> Result<Response> {
    let Some(then) = Then::named(how) else {
        return Response::error("not found", 404);
    };
    answer(in_call(state, &store.0, write_invite_then(store.clone(), then)).await?)
}

/// How many invites the Accounts object holds, for the rollback tests to count.
pub fn invites(store: &DoAccountStore) -> Result<Response> {
    let count = store
        .0
        .tx()
        .row("SELECT COUNT(*) FROM invites", vec![])
        .and_then(|row| row.map_or(Ok(0), |r| r.uint(0)));
    match count {
        Ok(n) => Response::from_json(&n),
        Err(e) => Response::error(e.to_string(), 500),
    }
}

fn answer(answer: ApiResult<()>) -> Result<Response> {
    match answer {
        Ok(()) => Response::ok("the call succeeded"),
        Err(e) => Response::error(e.message, e.code.http_status()),
    }
}

/// What a call does after it writes.
enum Then {
    /// Answers an error, the transaction still open: dropped, so rolled back.
    Fail,
    /// Drops the transaction and answers success: rolled back, and an internal error.
    Abandon,
    /// Commits, then answers an error: the write stays.
    CommitAndFail,
}

impl Then {
    fn named(how: &str) -> Option<Then> {
        match how {
            "fail" => Some(Then::Fail),
            "abandon" => Some(Then::Abandon),
            "commit_then_fail" => Some(Then::CommitAndFail),
            _ => None,
        }
    }
}

async fn write_then(store: DoStore, id: NamespaceId, then: Then) -> ApiResult<()> {
    let mut tx = store.write_namespace(id).await?;
    let seq = tx.next_seq().await?;
    tx.put_entry(&EntryRow {
        entry_id: EntryId::random(),
        parent_id: EntryId::ROOT,
        kind: EntryKind::File,
        name_tag: NameTag::from_bytes([seq as u8; 32]),
        rev: 1,
        deleted: false,
        seq,
    })
    .await?;
    match then {
        Then::Fail => Err(ApiError::internal()),
        Then::Abandon => {
            drop(tx);
            Ok(())
        }
        Then::CommitAndFail => {
            tx.commit().await?;
            Err(ApiError::internal())
        }
    }
}

async fn write_invite_then(store: DoAccountStore, then: Then) -> ApiResult<()> {
    let mut code_hash = [0; 32];
    getrandom::fill(&mut code_hash).map_err(|_| ApiError::internal())?;
    let mut tx = store.write_accounts().await?;
    tx.insert_invite(&InviteRow {
        code_hash,
        username: "rollback".into(),
        user_id: UserId::random(),
        namespace_id: NamespaceId::random(),
        created_at: 0,
        expires_at: 0,
        used_at: None,
        quota_bytes: None,
    })
    .await?;
    match then {
        Then::Fail => Err(ApiError::internal()),
        Then::Abandon => {
            drop(tx);
            Ok(())
        }
        Then::CommitAndFail => {
            tx.commit().await?;
            Err(ApiError::internal())
        }
    }
}

// ---- Backups ---------------------------------------------------------------------------

/// `__backup_check`: the test instance's hourly backup check, on its clock. Answers
/// `{"took": <name>, "size": <bytes>}`, or `{"took": null}` when none was due. Its query
/// may set smaller pages and parts than the deployed Worker's: `?revisions=R&refs=C`,
/// and `&part=P`, no smaller than R2 takes.
pub async fn backup_check(env: &Env, instance: &str, req: &Request) -> Result<Response> {
    let (accounts, now) = match self::instance(env, instance).await {
        Ok(found) => found,
        Err(e) => return crate::wire::error(e),
    };
    let url = req.url()?;
    let value = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.parse::<u32>().ok())
    };
    let default = crate::backup::Sizes::DEFAULT;
    let sizes = crate::backup::Sizes {
        page: crate::storage::PageLimits::at_most(value("revisions"), value("refs")),
        part: value("part").map_or(default.part, |p| {
            (p as usize).clamp(crate::backup::Sizes::MIN_PART, default.part)
        }),
    };
    match crate::backup::hourly(env, &accounts, now, sizes).await {
        Ok(Some((name, size))) => {
            Response::from_json(&serde_json::json!({ "took": name, "size": size }))
        }
        Ok(None) => Response::from_json(&serde_json::json!({ "took": null })),
        Err(e) => crate::wire::error(e),
    }
}

/// `__restore_stopped?name=N&pages=P`: the test instance's restore of backup `N`, stopped
/// after `P` pages are written, as an interruption would stop it. Answers 500, as an
/// interrupted restore does, or the restore's refusal.
pub async fn restore_stopped(env: &Env, instance: &str, req: &Request) -> Result<Response> {
    let (accounts, _) = match self::instance(env, instance).await {
        Ok(found) => found,
        Err(e) => return crate::wire::error(e),
    };
    let url = req.url()?;
    let value = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    let name = value("name").unwrap_or_default();
    let pages = value("pages").and_then(|p| p.parse().ok()).unwrap_or(0);
    let restored = async {
        let key = crate::backup::configured_key(env)?.ok_or_else(crate::backup::no_key)?;
        crate::backup::restore(env, &accounts, &key, &name, Some(pages)).await
    };
    crate::wire::answer(restored.await)
}

/// `GET` or `PUT /__conformance/bucket/<key>`: an object in the bucket, read or written
/// whole.
pub async fn bucket(env: &Env, method: Method, key: &str, body: &[u8]) -> Result<Response> {
    let objects = crate::r2::Objects::new(env)?;
    match method {
        Method::Get => match objects.get(key).await? {
            Some(bytes) => Response::from_bytes(bytes),
            None => Response::error("no such object", 404),
        },
        Method::Put => {
            objects.put(key, body.to_vec()).await?;
            Response::empty()
        }
        _ => Response::error("GET or PUT", 405),
    }
}

// ---- Test instances --------------------------------------------------------------------

/// The Accounts object of the test instance `instance`: each test has its own users, and
/// its own failed sign-ins, although every test comes from the same address.
pub fn accounts_name(instance: &str) -> String {
    format!("accounts/{instance}")
}

/// The Accounts object a test instance's requests use, and the time on its clock.
pub async fn instance(env: &Env, instance: &str) -> ApiResult<(String, i64)> {
    let name = accounts_name(instance);
    let now = AccountsStub::new(env, &name)?.test_clock().await?;
    Ok((name, now))
}

#[derive(Deserialize)]
struct Advance {
    advance: i64,
}

/// `GET __clock`: the time on the instance's clock, which stands still from its first
/// use until a test moves it, as the home server's test clock does. `POST __clock
/// {advance}` moves it forward by that many seconds.
pub fn clock(store: &DoAccountStore, method: Method, body: &[u8]) -> Result<Response> {
    let mut tx = store.0.tx();
    let now = (|| {
        tx.write(
            "CREATE TABLE IF NOT EXISTS test_clock (id INTEGER PRIMARY KEY CHECK (id = 1), \
             now INTEGER NOT NULL)",
            vec![],
        )?;
        tx.write(
            "INSERT OR IGNORE INTO test_clock (id, now) VALUES (1, ?)",
            vec![worker::SqlStorageValue::Integer(crate::now())],
        )?;
        if method == Method::Post {
            let Advance { advance } = serde_json::from_slice(body).map_err(crate::sql::err)?;
            tx.write(
                "UPDATE test_clock SET now = now + ?",
                vec![worker::SqlStorageValue::Integer(advance)],
            )?;
        }
        tx.row("SELECT now FROM test_clock", vec![])?
            .map_or(Ok(0), |r| r.int(0))
    })();
    tx.commit();
    match now {
        Ok(now) => Response::from_json(&now),
        Err(e) => crate::wire::error(internal(e)),
    }
}

#[derive(Deserialize)]
struct NewNamespace {
    #[serde(with = "klenba_protocol::codec::hex")]
    namespace: NamespaceId,
    #[serde(with = "klenba_protocol::codec::hex")]
    owner: UserId,
}

#[derive(Deserialize)]
struct NewMount {
    #[serde(with = "klenba_protocol::codec::hex")]
    user: UserId,
    #[serde(with = "klenba_protocol::codec::hex")]
    namespace: NamespaceId,
    path: String,
}

/// `POST __namespace {namespace, owner}`: a namespace owned by `owner`, as a shared
/// folder would be. Shared folders are not a feature yet, so only tests make them.
pub async fn add_namespace(store: &DoAccountStore, body: &[u8]) -> Result<Response> {
    let added = async {
        let new: NewNamespace = serde_json::from_slice(body).map_err(internal)?;
        let mut tx = store.write_accounts().await?;
        tx.insert_namespace(new.namespace, new.owner).await?;
        tx.commit().await?;
        ApiResult::Ok(())
    };
    answer(added.await)
}

/// `POST __mount {user, namespace, path}`: `namespace` mounted for `user` at `path`.
pub async fn add_mount(store: &DoAccountStore, body: &[u8]) -> Result<Response> {
    let added = async {
        let new: NewMount = serde_json::from_slice(body).map_err(internal)?;
        let mut tx = store.write_accounts().await?;
        tx.insert_mount(new.user, new.namespace, &new.path).await?;
        tx.commit().await?;
        ApiResult::Ok(())
    };
    answer(added.await)
}

// ---- A namespace object's cleanup alarm --------------------------------------------------

/// The test routes of a namespace object's alarm.
pub struct Upkeep<'a> {
    pub state: &'a State,
    pub store: &'a DoStore,
    pub chunks: &'a crate::r2::Chunks,
    pub notifier: &'a klenba_rules::notify::LocalNotifier,
}

#[derive(Deserialize)]
struct At {
    now: i64,
}

#[derive(Deserialize)]
struct Leftover {
    #[serde(with = "klenba_protocol::codec::hex")]
    id: klenba_core::ChunkId,
}

impl Upkeep<'_> {
    /// - `GET __alarm_time`: when the alarm is set, in Unix milliseconds, or `null`.
    /// - `POST __alarm {now}`: the alarm's work as if at `now`, as when it fires: the
    ///   alarm is no longer set while it runs.
    /// - `POST __leftover {id}`: bytes stored in R2 for the chunk under a new name, with
    ///   no record; answers the name.
    /// - `GET __stored`: the file names in R2 for this namespace.
    pub async fn route(&self, test: &str, ns: NamespaceId, body: &[u8]) -> Result<Response> {
        match test {
            "__alarm_time" => Response::from_json(&self.state.storage().get_alarm().await?),
            "__alarm" => {
                let At { now } = serde_json::from_slice(body)?;
                self.state.storage().delete_alarm().await?;
                let removed =
                    crate::upkeep::run(self.state, self.store, self.chunks, self.notifier, now)
                        .await?;
                Response::from_json(&removed)
            }
            "__leftover" => {
                let Leftover { id } = serde_json::from_slice(body)?;
                let bytes = worker::js_sys::Uint8Array::from(&[7u8; 64][..]);
                let name = self.chunks.put(ns, id, &bytes).await?;
                Response::from_json(&name.as_db())
            }
            "__stored" => {
                let stored = self.chunks.list(ns).await?;
                let names: Vec<String> = stored.iter().map(|b| b.name.file_name(b.id)).collect();
                Response::from_json(&names)
            }
            _ => Response::error("not found", 404),
        }
    }
}
