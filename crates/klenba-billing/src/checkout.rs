//! A customer's side of a payment (D12, D15): checking a username before they pay, and the
//! page they return to after.
//!
//! The check is a courtesy, not a guarantee: two customers can pick the same name within
//! minutes, and the payment then keeps and the customer chooses another (`payments`).

use crate::http::is_username;
use crate::traits::{NameRequests, Pickups, ProvisioningApi, Result, Store, Transactions};

/// What a name can be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Free,
    /// An account, an invite or a paying customer has it.
    Taken,
    /// Not a name the server could have.
    Invalid,
}

/// Whether `username` can be chosen now. The records are asked first, which is cheap and
/// covers every customer who has paid; the server's users cover the accounts it made without
/// this service.
pub async fn availability<S: Store, A: ProvisioningApi>(
    store: &S,
    api: &A,
    username: &str,
) -> Result<Availability> {
    if !is_username(username) {
        return Ok(Availability::Invalid);
    }
    if store.live_by_username(username).await?.is_some() {
        return Ok(Availability::Taken);
    }
    // The server's own answer: its users list leaves out a name that an unused invite holds.
    Ok(if api.reserved(username).await? {
        Availability::Taken
    } else {
        Availability::Free
    })
}

/// What the page a customer returns to is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// The provider's events have not arrived yet: ask again in a moment.
    Pending,
    /// The invite code, which this answer is the only one to give.
    Code { code: String, expires_at: i64 },
    /// The code was shown before; the email has it.
    AlreadyShown,
    /// The invite ended before the code was used.
    Expired,
    /// The name was taken after the payment, and the customer has a link to choose another.
    /// The token is the link's: the page holding the transaction's ID is as entitled to it as
    /// to the invite code, and offers the choice at once.
    NameTaken { token: String },
    /// A returning customer's payment went to their own account, which needs no invite.
    Returned,
}

pub struct Return<'a, T, K, N, S> {
    pub transactions: &'a T,
    pub pickups: &'a K,
    pub names: &'a N,
    pub store: &'a S,
}

impl<T: Transactions, K: Pickups, N: NameRequests, S: Store> Return<'_, T, K, N, S> {
    /// What to tell the customer who paid in `transaction_id`, at `now` (unix seconds). The
    /// transaction's ID is all they hold, as unguessable as the code it leads to.
    pub async fn landing(&self, transaction_id: &str, now: i64) -> Result<Landing> {
        let Some(subscription_id) = self.transactions.subscription_of(transaction_id).await? else {
            return Ok(Landing::Pending);
        };
        self.landing_of(&subscription_id, now).await
    }

    /// What to tell the customer who holds the token of a name request, as `landing` does for
    /// the one who holds the transaction's ID: after they choose a name, the code once.
    pub async fn landing_for_token(&self, token: &str, now: i64) -> Result<Landing> {
        let Some(request) = self.names.by_token(token).await? else {
            return Ok(Landing::Pending);
        };
        self.landing_of(&request.subscription_id, now).await
    }

    async fn landing_of(&self, subscription_id: &str, now: i64) -> Result<Landing> {
        let subscription_id = subscription_id.to_owned();
        if let Some(pickup) = self.pickups.get(&subscription_id).await? {
            if pickup.expires_at <= now {
                return Ok(Landing::Expired);
            }
            if !self.pickups.claim_shown(&subscription_id, now).await? {
                return Ok(Landing::AlreadyShown);
            }
            return Ok(Landing::Code {
                code: pickup.code,
                expires_at: pickup.expires_at,
            });
        }
        if let Some(request) = self.names.get(&subscription_id).await? {
            return Ok(Landing::NameTaken {
                token: request.token,
            });
        }
        // A payment that attached a lapsed account made no invite: the record the payment
        // took over is the sign that it was handled.
        if let Some(record) = self.store.get(&subscription_id).await?
            && record.attached_at.is_some()
        {
            return Ok(Landing::Returned);
        }
        Ok(Landing::Pending)
    }
}

#[cfg(test)]
mod tests;
