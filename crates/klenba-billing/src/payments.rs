//! A first payment makes an account (the `hosted-billing` spec: "A payment makes an
//! account"; D4, D15). The customer chose a username at the checkout, and paid: the invite
//! is made with the plan's quota and goes to them by email and on the page they return to.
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
//! If the name is taken, the payment stands and the customer chooses another (D15): a
//! [`NameRequest`] with a token they hold is kept and mailed as a link, and
//! [`FirstPayment::choose`] takes the token and a new name through the same steps.
//!
//! A returning customer's payment makes no invite: with the token of a verified code (D14), it
//! attaches to the lapsed account it names ([`Store::attach`]) and restores the plan's quota.

use crate::http::is_username;
use crate::record::{NameRequest, Pickup, Subscription};
use crate::returning::{Random, Returning, random_symbols};
use crate::traits::{
    Checkout, Codes, Error, Invited, Mailer, NameRequests, Pickups, Provider, ProviderSub,
    ProvisioningApi, Result, Status, Store,
};

/// How many symbols a name token has: 130 bits.
const TOKEN_LEN: usize = 26;

/// What handling an event about a subscription did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The account's invite was made and mailed by this or an earlier delivery.
    Provisioned,
    /// The provider does not say the subscription is paid: nothing to do yet.
    NotPaid,
    /// The name was taken before the payment made an account. The payment stands, and the
    /// customer has been sent a link to choose another.
    NameTaken,
    /// A returning customer's payment was attached to their lapsed account (D14): its quota is
    /// the new plan's, and no invite was made.
    Returned,
}

/// What choosing a name came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chosen {
    /// The invite was made for the name and mailed, by this or an earlier choice.
    Provisioned,
    /// No payment holds this token.
    NoSuchToken,
    /// Not a name the server could have.
    Invalid,
    /// The name is taken too: choose again.
    Taken,
    /// A name was already chosen for this payment, and it is another.
    AlreadyChosen,
    /// The provider no longer says the subscription is paid.
    NotPaid,
}

pub struct FirstPayment<'a, P, A, S, K, N, M, R, C> {
    pub provider: &'a P,
    pub api: &'a A,
    pub store: &'a S,
    pub pickups: &'a K,
    pub names: &'a N,
    pub mailer: &'a M,
    pub random: &'a R,
    /// The verified return codes, for a returning customer's token.
    pub codes: &'a C,
}

/// How long a delivery that is making an invite or sending a mail is waited for before another
/// takes over.
const CLAIM_SECS: i64 = 5 * 60;

/// How far the steps got.
enum Step {
    Done,
    Taken,
}

impl<
    P: Provider,
    A: ProvisioningApi,
    S: Store,
    K: Pickups,
    N: NameRequests,
    M: Mailer,
    R: Random,
    C: Codes,
> FirstPayment<'_, P, A, S, K, N, M, R, C>
{
    /// Handles an event about `subscription_id`, at `now` (unix seconds). Safe to call
    /// again for the same subscription after any result, and from two places at once.
    pub async fn handle(&self, subscription_id: &str, now: i64) -> Result<Outcome> {
        let state = self.provider.subscription(subscription_id).await?;
        if !paid(&state, now) {
            return Ok(Outcome::NotPaid);
        }

        if let Some(record) = self.store.get(subscription_id).await? {
            if record.attached_at.is_some() {
                return self.restore(&record, now).await;
            }
            return match self.finish(&record, now).await? {
                Step::Done => Ok(Outcome::Provisioned),
                Step::Taken => {
                    // The claim was made by an earlier delivery whose invite did not get
                    // as far as a code, and the name is taken after all.
                    self.name_needed(subscription_id, &record.email, now)
                        .await?;
                    Ok(Outcome::NameTaken)
                }
            };
        }
        if let Some(request) = self.names.get(subscription_id).await? {
            self.send_link(&request, now).await?;
            return Ok(Outcome::NameTaken);
        }

        let checkout = self.provider.checkout(subscription_id).await?;
        if let Some(outcome) = self.attach(subscription_id, &checkout, &state, now).await? {
            return Ok(outcome);
        }
        let username = checkout
            .username
            .filter(|name| is_username(name))
            .ok_or_else(|| Error("a payment whose checkout names no usable username".into()))?;
        match self
            .provision(subscription_id, &username, &checkout.email, &state, now)
            .await?
        {
            Step::Done => Ok(Outcome::Provisioned),
            Step::Taken => {
                self.name_needed(subscription_id, &checkout.email, now)
                    .await?;
                Ok(Outcome::NameTaken)
            }
        }
    }

    /// A customer whose name was taken chooses another, with the token they were sent. The
    /// same steps run as for a first payment, so a choice submitted twice makes one invite.
    pub async fn choose(&self, token: &str, username: &str, now: i64) -> Result<Chosen> {
        let Some(request) = self.names.by_token(token).await? else {
            return Ok(Chosen::NoSuchToken);
        };
        if !is_username(username) {
            return Ok(Chosen::Invalid);
        }
        let id = &request.subscription_id;
        let state = self.provider.subscription(id).await?;
        if !paid(&state, now) {
            return Ok(Chosen::NotPaid);
        }

        // A name was chosen before: the record is the truth, whatever is asked now.
        let step = match self.store.get(id).await? {
            Some(record) if record.username == username => self.finish(&record, now).await?,
            Some(_) => return Ok(Chosen::AlreadyChosen),
            None => {
                self.provision(id, username, &request.email, &state, now)
                    .await?
            }
        };
        Ok(match step {
            Step::Done => Chosen::Provisioned,
            Step::Taken => Chosen::Taken,
        })
    }

    /// Claims the name with a record and carries on from there.
    /// A returning customer's first payment (D14), if it is one that can be attached: the
    /// checkout carries the token of a verified code for a username, and that username is held by
    /// a lapsed record. `None` for anything else, which is then an ordinary first payment: a
    /// token that has expired, or an account that was deleted since, leaves the name to be
    /// made or taken again like any other.
    async fn attach(
        &self,
        subscription_id: &str,
        checkout: &Checkout,
        state: &ProviderSub,
        now: i64,
    ) -> Result<Option<Outcome>> {
        let (Some(token), Some(username)) = (
            checkout.return_token.as_deref(),
            checkout.username.as_deref().filter(|n| is_username(n)),
        ) else {
            return Ok(None);
        };
        if !self.returning().holds(username, token, now).await? {
            return Ok(None);
        }
        let Some(old) = self.store.live_by_username(username).await? else {
            return Ok(None);
        };
        if old.lapsed_at.is_none() {
            return Ok(None);
        }
        let new = Subscription::new(
            subscription_id,
            username,
            &checkout.email,
            state.plan,
            state.period,
        );
        if !self.store.attach(&old.subscription_id, &new, now).await? {
            // Another delivery of this payment attached it first, or the account changed.
            return match self.store.get(subscription_id).await? {
                Some(record) if record.attached_at.is_some() => {
                    Ok(Some(self.restore(&record, now).await?))
                }
                _ => Ok(None),
            };
        }
        let Some(record) = self.store.get(subscription_id).await? else {
            return Err(Error("the attached record is not there".into()));
        };
        Ok(Some(self.restore(&record, now).await?))
    }

    /// The rest of an attach, from wherever it got to: the plan's quota on the account, then the
    /// token used up. Safe to run again. An account that was never made (the earlier invite was
    /// not used) is made as for a first payment.
    async fn restore(&self, record: &Subscription, now: i64) -> Result<Outcome> {
        let quota = Some(record.plan.quota_bytes());
        if self.api.set_quota(&record.username, quota).await? {
            self.returning().spend(&record.username).await?;
            return Ok(Outcome::Returned);
        }
        match self.finish(record, now).await? {
            Step::Done => Ok(Outcome::Provisioned),
            Step::Taken => {
                self.name_needed(&record.subscription_id, &record.email, now)
                    .await?;
                Ok(Outcome::NameTaken)
            }
        }
    }

    fn returning(&self) -> Returning<'_, C, S, M, R> {
        Returning {
            codes: self.codes,
            store: self.store,
            mailer: self.mailer,
            random: self.random,
        }
    }

    async fn provision(
        &self,
        subscription_id: &str,
        username: &str,
        email: &str,
        state: &ProviderSub,
        now: i64,
    ) -> Result<Step> {
        let record = Subscription::new(subscription_id, username, email, state.plan, state.period);
        if self.store.claim(&record).await? {
            return self.finish(&record, now).await;
        }
        // Not kept: either another delivery of this payment has the record, or another
        // subscription holds the name.
        match self.store.get(subscription_id).await? {
            Some(existing) => self.finish(&existing, now).await,
            None => Ok(Step::Taken),
        }
    }

    /// The invite and the mail, from wherever they got to.
    async fn finish(&self, record: &Subscription, now: i64) -> Result<Step> {
        let id = &record.subscription_id;
        let pickup = match self.pickups.get(id).await? {
            Some(pickup) => pickup,
            None => {
                // Only one delivery asks the server for the invite. Another that finds the
                // server refusing the name could not tell the invite just made for this
                // payment from a stranger's account, and would give the name away.
                if !self.store.claim_invite(id, now, now - CLAIM_SECS).await? {
                    return Err(Error(
                        "another delivery of this payment is making the invite".into(),
                    ));
                }
                match self.make_invite(record).await {
                    Ok(Some(pickup)) => pickup,
                    Ok(None) => {
                        self.store.release(id).await?;
                        return Ok(Step::Taken);
                    }
                    Err(e) => {
                        // If this fails too, the claim goes stale and the next delivery
                        // after that takes it over.
                        let _ = self.store.release_invite(id).await;
                        return Err(e);
                    }
                }
            }
        };

        if pickup.mailed_at.is_none() {
            // The events of one purchase arrive together, and each would send the mail.
            if !self
                .pickups
                .claim_mailing(id, now, now - CLAIM_SECS)
                .await?
            {
                return self.mailed_by_another(id).await.map(|()| Step::Done);
            }
            if let Err(e) = self
                .mailer
                .invite(record, &pickup.code, pickup.expires_at)
                .await
            {
                // If this fails too, the claim goes stale and a later delivery takes it.
                let _ = self.pickups.release_mailing(id).await;
                return Err(e);
            }
            self.pickups
                .put(&Pickup {
                    mailed_at: Some(now),
                    ..pickup
                })
                .await?;
        }
        Ok(Step::Done)
    }

    /// Asks the server for the invite and keeps its code; `None` if the name has an account
    /// or an invite already.
    async fn make_invite(&self, record: &Subscription) -> Result<Option<Pickup>> {
        let quota = Some(record.plan.quota_bytes());
        match self.api.invite(&record.username, quota).await? {
            Invited::Created(invite) => {
                let pickup = Pickup {
                    subscription_id: record.subscription_id.clone(),
                    username: record.username.clone(),
                    code: invite.code,
                    expires_at: invite.expires_at,
                    mailed_at: None,
                };
                self.pickups.put(&pickup).await?;
                Ok(Some(pickup))
            }
            Invited::Taken => Ok(None),
        }
    }

    /// Keeps a request for another name, if the payment has none, and sends its link.
    async fn name_needed(&self, subscription_id: &str, email: &str, now: i64) -> Result<()> {
        let request = NameRequest {
            subscription_id: subscription_id.to_owned(),
            email: email.to_owned(),
            token: random_symbols(self.random, TOKEN_LEN)?,
            created_at: now,
            mailed_at: None,
        };
        // Another delivery may have made one already, with its own token: that one stands.
        self.names.claim(&request).await?;
        let kept = self
            .names
            .get(subscription_id)
            .await?
            .ok_or_else(|| Error("a name request that was just kept is gone".into()))?;
        self.send_link(&kept, now).await
    }

    async fn send_link(&self, request: &NameRequest, now: i64) -> Result<()> {
        let id = &request.subscription_id;
        if request.mailed_at.is_none() {
            if !self.names.claim_mailing(id, now, now - CLAIM_SECS).await? {
                let sent = self
                    .names
                    .get(id)
                    .await?
                    .is_some_and(|r| r.mailed_at.is_some());
                return if sent { Ok(()) } else { Err(busy()) };
            }
            if let Err(e) = self.mailer.name_taken(&request.email, &request.token).await {
                let _ = self.names.release_mailing(id).await;
                return Err(e);
            }
            self.names.mark_mailed(id, now).await?;
        }
        Ok(())
    }

    /// The claim to mail the invite was not won: fine if the mail has gone, and otherwise an
    /// error, so that the provider sends the event again once the other delivery is done.
    async fn mailed_by_another(&self, id: &str) -> Result<()> {
        let sent = self
            .pickups
            .get(id)
            .await?
            .is_some_and(|p| p.mailed_at.is_some());
        if sent { Ok(()) } else { Err(busy()) }
    }
}

/// Paid: active, or cancelled with the paid term still ahead. A charge being retried is not
/// a first payment.
fn paid(state: &ProviderSub, now: i64) -> bool {
    match state.status {
        Status::Active => true,
        Status::Retrying => false,
        Status::Cancelled { effective_at } => effective_at > now,
    }
}

#[cfg(test)]
mod tests;

fn busy() -> Error {
    Error("another delivery of this payment is sending its mail".into())
}
