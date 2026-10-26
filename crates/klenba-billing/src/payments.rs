//! A first payment makes an account (the `hosted-billing` spec: "A payment makes an
//! account"; D4). The customer chose a username at the checkout, and paid: the invite is
//! made with the plan's quota and goes to them by email and on the page they return to.
//!
//! Paddle may send the same event twice, at once, or again after a failure half way. So
//! the handling is a few steps that each leave a trace and are each skipped if their trace
//! is there:
//!
//! 1. **Claim** the username with a record. Only one claim of a subscription, and one live
//!    claim of a username, succeeds.
//! 2. **Invite**, and keep the code as a [`Pickup`]. The code can only be had when the
//!    invite is made, so it is kept at once; a failure before that is tried again whole.
//! 3. **Mail** the code, and note that it was sent.
//!
//! A returning customer's payment is not handled here: it attaches to an existing account
//! (D14), and the handler says so rather than make a second one.

use crate::http::is_username;
use crate::record::{Pickup, Subscription};
use crate::traits::{
    Error, Invited, Mailer, Pickups, Provider, ProvisioningApi, Result, Status, Store,
};

/// What handling an event about a subscription did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The account's invite was made and mailed by this or an earlier delivery.
    Provisioned,
    /// The provider does not say the subscription is paid: nothing to do yet.
    NotPaid,
    /// The username has an account or a pending invite that is not this payment's. The
    /// payment has to be refunded, which is not done here; the record is released.
    UsernameTaken,
}

pub struct FirstPayment<'a, P, A, S, K, M> {
    pub provider: &'a P,
    pub api: &'a A,
    pub store: &'a S,
    pub pickups: &'a K,
    pub mailer: &'a M,
}

impl<P: Provider, A: ProvisioningApi, S: Store, K: Pickups, M: Mailer>
    FirstPayment<'_, P, A, S, K, M>
{
    /// Handles an event about `subscription_id`, at `now` (unix seconds). Safe to call
    /// again for the same subscription after any result, and from two places at once.
    pub async fn handle(&self, subscription_id: &str, now: i64) -> Result<Outcome> {
        let state = self.provider.subscription(subscription_id).await?;
        // Paid: active, or cancelled with the paid term still ahead. A charge being retried
        // is not a first payment.
        let paid = match state.status {
            Status::Active => true,
            Status::Retrying => false,
            Status::Cancelled { effective_at } => effective_at > now,
        };
        if !paid {
            return Ok(Outcome::NotPaid);
        }

        let record = match self.store.get(subscription_id).await? {
            Some(record) => record,
            None => match self.claim(subscription_id, &state).await? {
                Claimed::Record(record) => record,
                Claimed::Lost(outcome) => return Ok(outcome),
            },
        };

        let pickup = match self.pickups.get(subscription_id).await? {
            Some(pickup) => pickup,
            None => {
                let quota = Some(record.plan.quota_bytes());
                match self.api.invite(&record.username, quota).await? {
                    Invited::Created(invite) => {
                        let pickup = Pickup {
                            subscription_id: subscription_id.to_owned(),
                            username: record.username.clone(),
                            code: invite.code,
                            expires_at: invite.expires_at,
                            mailed_at: None,
                        };
                        self.pickups.put(&pickup).await?;
                        pickup
                    }
                    Invited::Taken => {
                        self.store.release(subscription_id).await?;
                        return Ok(Outcome::UsernameTaken);
                    }
                }
            }
        };

        if pickup.mailed_at.is_none() {
            self.mailer
                .invite(&record, &pickup.code, pickup.expires_at)
                .await?;
            self.pickups
                .put(&Pickup {
                    mailed_at: Some(now),
                    ..pickup
                })
                .await?;
        }
        Ok(Outcome::Provisioned)
    }

    /// Reads what the checkout carried and keeps the record, if this delivery is the one
    /// that gets to.
    async fn claim(
        &self,
        subscription_id: &str,
        state: &crate::traits::ProviderSub,
    ) -> Result<Claimed> {
        let checkout = self.provider.checkout(subscription_id).await?;
        if checkout.return_token.is_some() {
            return Err(Error(
                "a returning customer's payment is not handled yet".into(),
            ));
        }
        let username = checkout
            .username
            .filter(|name| is_username(name))
            .ok_or_else(|| Error("a payment whose checkout names no usable username".into()))?;
        let record = Subscription::new(
            subscription_id,
            &username,
            &checkout.email,
            state.plan,
            state.period,
        );
        if self.store.claim(&record).await? {
            return Ok(Claimed::Record(record));
        }
        // Not kept: either another delivery of this payment has the record, or another
        // subscription holds the name.
        match self.store.get(subscription_id).await? {
            Some(record) => Ok(Claimed::Record(record)),
            None => Ok(Claimed::Lost(Outcome::UsernameTaken)),
        }
    }
}

enum Claimed {
    Record(Subscription),
    Lost(Outcome),
}

#[cfg(test)]
mod tests;
