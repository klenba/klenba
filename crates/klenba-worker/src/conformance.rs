//! Test-only routes, built with the `conformance` feature: klenba-rules' namespace cases
//! run inside the Worker, and calls the rollback tests need. Never deployed.

use klenba_core::metadata::EntryKind;
use klenba_core::{EntryId, NameTag, NamespaceId};
use klenba_rules::conformance::{FreshNamespace, namespace};
use klenba_rules::error::{ApiError, ApiResult};
use klenba_rules::store::{EntryRow, NamespaceStore, NamespaceTx};
use worker::{Response, Result, State};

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

/// A call that writes, then: `fail` answers an error with its transaction open, and
/// `abandon` drops the transaction uncommitted, so either rolls back; `commit_then_fail`
/// commits, then answers an error, and keeps its write.
pub async fn rollback(
    state: &State,
    store: &DoStore,
    id: NamespaceId,
    how: &str,
) -> Result<Response> {
    let then = match how {
        "fail" => Then::Fail,
        "abandon" => Then::Abandon,
        "commit_then_fail" => Then::CommitAndFail,
        _ => return Response::error("not found", 404),
    };
    let answer = in_call(state, store, write_then(store.clone(), id, then)).await?;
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
