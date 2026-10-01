//! A call: the unit of atomicity on a Durable Object (`klenba_rules::store`, "Per
//! transaction, or per call").

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use futures::FutureExt;
use klenba_rules::error::{ApiError, ApiResult};
use worker::{Error, Result, State};

use crate::storage::{CallState, DoStore};

/// Runs `call` inside one storage transaction. It rolls back when the call abandons a
/// transaction that wrote, and a call that otherwise succeeded then answers as an
/// internal error, since it did not do what it said. A call that answers an error keeps
/// what it committed, as on SQLite: a failed sign-in commits its count, then answers 401.
///
/// The call must finish without ever waiting: nothing in the rules does real I/O, and
/// a wait would let another request in mid-call. So it is polled once, and a call that
/// is not finished by then fails ("the rules waited inside a call").
///
/// The outer `Result` is the runtime's (the transaction could not run); the inner one is
/// the call's own answer.
pub async fn in_call<T: 'static>(
    state: &State,
    store: &DoStore,
    call: impl Future<Output = ApiResult<T>> + 'static,
) -> Result<ApiResult<T>> {
    *store.call.lock().expect("not poisoned") = CallState::default();
    let slot: Rc<RefCell<Option<ApiResult<T>>>> = Rc::default();
    let (out, call_state) = (slot.clone(), store.call.clone());
    let finished = state
        .storage()
        .transaction(move |_transaction| async move {
            let result = call
                .now_or_never()
                .ok_or_else(|| Error::RustError("the rules waited inside a call".into()))?;
            let abandoned = call_state.lock().expect("not poisoned").abandoned;
            let result = match result {
                Ok(_) if abandoned => {
                    worker::console_error!("a call abandoned a transaction that wrote");
                    Err(ApiError::internal())
                }
                other => other,
            };
            *out.borrow_mut() = Some(result);
            if abandoned {
                Err(Error::RustError(
                    "the call abandoned a transaction that wrote, and was rolled back".into(),
                ))
            } else {
                Ok(())
            }
        })
        .await;
    let result = slot.borrow_mut().take();
    match (finished, result) {
        // The call ran: its answer stands, whether it committed or was rolled back.
        (_, Some(result)) => Ok(result),
        (Err(e), None) => Err(e),
        (Ok(()), None) => Err(Error::RustError("the call left no answer".into())),
    }
}
