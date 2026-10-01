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
use worker::{Response, Result, State};

use crate::account_store::DoAccountStore;
use crate::call::in_call;
use crate::storage::DoStore;

/// The object is the namespace, so a case's one namespace is whichever ID it asks for.
impl FreshNamespace for DoStore {
    async fn fresh_namespace(&self, n: u8) -> NamespaceId {
        NamespaceId::from_bytes([n; 16])
    }
}

/// Runs the namespace case `name` against this object's storage: 200 when it passes. A
/// failing case panics, which fails the request, and the panic hook logs why.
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
        operations_and_revisions,
        revision_conflicts,
        tree_rules,
        chunk_references,
        one_conflict_does_not_sink_the_batch,
        edit_beats_delete,
        changes_feed,
        revision_feed,
        recording_chunks,
        cleanup_of_uncommitted_chunks,
        sweeping_leftovers,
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
        devices,
        namespaces_and_mounts,
        owners_and_their_quota,
        a_signed_in_device_brings_its_mounts,
        failed_sign_ins_are_kept_per_key,
        ten_failed_sign_ins_throttle_until_the_window_passes,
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
