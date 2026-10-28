//! A subscription's state and an account's quota (the `hosted-billing` spec: "A change of
//! plan", "A lapse makes the account read-only"). Needs only the provisioning API, so it
//! cannot delete: an account is made read-only here and removed in [`crate::deletion`].

use klenba_protocol::AdminUser;

use crate::plan::Plan;
use crate::record::Subscription;
use crate::traits::{
    Mailer, Notice, Provider, ProviderSub, ProvisioningApi, Result, Status, Store,
};
use crate::{DAY, FINAL_WARNING_DAYS, GRACE_DAYS};

/// What the quota should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The plan's size.
    Plan(Plan),
    /// Zero, so that every upload fails and downloads work (D5). Not the account's usage:
    /// that would let a customer who deletes files upload as many until the next pass.
    Zero,
    /// Whatever it is.
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LapseChange {
    Keep,
    /// Begins at this time.
    Begin(i64),
    /// A payment succeeded.
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assessment {
    pub quota: Target,
    pub lapse: LapseChange,
}

/// Whether the provider's state means the account is paid for: not a reason to delete.
/// A charge still being retried is not a lapse, and is not paid either, so it is neither
/// a reason to start one nor to end one.
pub fn paid_for(sub: &ProviderSub, now: i64) -> bool {
    match sub.status {
        Status::Active | Status::Retrying => true,
        Status::Cancelled { effective_at } => effective_at > now,
    }
}

/// What the provider's current state of a subscription does to its account.
pub fn assess(record: &Subscription, sub: &ProviderSub, now: i64) -> Assessment {
    match sub.status {
        Status::Active => Assessment {
            quota: Target::Plan(sub.plan),
            lapse: if record.lapsed_at.is_some() {
                LapseChange::Clear
            } else {
                LapseChange::Keep
            },
        },
        Status::Retrying => Assessment {
            quota: Target::Keep,
            lapse: LapseChange::Keep,
        },
        // A yearly plan cancelled in month 3 keeps its quota until the term ends.
        Status::Cancelled { effective_at } if effective_at > now => Assessment {
            quota: Target::Plan(sub.plan),
            lapse: LapseChange::Keep,
        },
        Status::Cancelled { effective_at } => Assessment {
            quota: Target::Zero,
            lapse: if record.lapsed_at.is_some() {
                LapseChange::Keep
            } else {
                LapseChange::Begin(effective_at)
            },
        },
    }
}

/// When a lapse that began at `lapsed_at` ends in deletion.
pub fn deletion_date(lapsed_at: i64) -> i64 {
    lapsed_at + GRACE_DAYS * DAY
}

/// When the last warning is due: `FINAL_WARNING_DAYS` before the deletion, at the latest.
pub fn final_warning_due(lapsed_at: i64) -> i64 {
    deletion_date(lapsed_at) - FINAL_WARNING_DAYS * DAY
}

pub struct Lapse<'a, P, A, M, S> {
    pub provider: &'a P,
    pub api: &'a A,
    pub mailer: &'a M,
    pub store: &'a S,
}

impl<P: Provider, A: ProvisioningApi, M: Mailer, S: Store> Lapse<'_, P, A, M, S> {
    /// The provider reported something about `subscription_id`: fetch its state and apply
    /// that, whatever the event said, so a replayed or reordered event cannot move the
    /// account backwards (D3). An unknown subscription is an error.
    pub async fn reconcile(&self, subscription_id: &str, now: i64) -> Result<()> {
        let record = self
            .store
            .get(subscription_id)
            .await?
            .ok_or_else(|| crate::Error(format!("no record of {subscription_id}")))?;
        let users = self.api.users().await?;
        self.apply(record, &users, now).await
    }

    /// The daily pass: every live record again, which puts right a quota that differs from
    /// the state (a lapsed account's is zero, D5), keeps a lapsed account's usage for the
    /// deletion log, and sends the warnings that are due. One account's failure does not stop the rest: the
    /// failures come back with the subscription they belong to.
    pub async fn daily(&self, now: i64) -> Result<Vec<(String, crate::Error)>> {
        let users = self.api.users().await?;
        let mut failures = Vec::new();
        for record in self.store.all().await? {
            if record.deleted_at.is_some() {
                continue;
            }
            let id = record.subscription_id.clone();
            if let Err(e) = self.apply(record, &users, now).await {
                failures.push((id, e));
            }
        }
        Ok(failures)
    }

    async fn apply(&self, mut record: Subscription, users: &[AdminUser], now: i64) -> Result<()> {
        let sub = self.provider.subscription(&record.subscription_id).await?;
        let assessment = assess(&record, &sub, now);
        let user = users.iter().find(|u| u.username == record.username);
        let mut changed = false;
        let mut cleared = false;

        if record.plan != sub.plan || record.period != sub.period {
            record.plan = sub.plan;
            record.period = sub.period;
            changed = true;
        }
        let want = match assessment.quota {
            Target::Plan(plan) => Some(plan.quota_bytes()),
            Target::Zero => Some(0),
            Target::Keep => None,
        };
        // No user: the invite is not yet used, and carries the plan's quota for when it is.
        // A lapse that began before the signup sets the quota on the next pass.
        if let (Some(want), Some(user)) = (want, user) {
            if user.quota_bytes != Some(want) {
                self.api.set_quota(&record.username, Some(want)).await?;
            }
            if assessment.quota == Target::Zero && record.last_usage_bytes != user.usage_bytes {
                record.last_usage_bytes = user.usage_bytes;
                changed = true;
            }
        }
        match assessment.lapse {
            LapseChange::Begin(at) => {
                record.lapsed_at = Some(at.min(now));
                changed = true;
            }
            LapseChange::Clear => {
                record.lapsed_at = None;
                record.lapse_warned_at = None;
                record.final_warned_at = None;
                changed = true;
                cleared = true;
            }
            LapseChange::Keep => {}
        }
        // Recorded before any email, so a failing mailer cannot undo the lapse.
        if changed {
            self.store.put(&record).await?;
        }
        if cleared {
            self.store.clear_notices(&record.subscription_id).await?;
        }

        let Some(lapsed_at) = record.lapsed_at else {
            return Ok(());
        };
        if assessment.quota != Target::Zero {
            return Ok(());
        }
        // Each notice is claimed before it is sent, so that events handled at the same time
        // send it once; a failed send gives the claim back, so that the next try sends it.
        if record.lapse_warned_at.is_none() {
            let id = &record.subscription_id;
            if self.store.claim_notice(id, Notice::LapseBegan, now).await? {
                let sent = self
                    .mailer
                    .lapse_began(&record, deletion_date(lapsed_at))
                    .await;
                self.settle(id, Notice::LapseBegan, now, sent).await?;
            }
        }
        if record.final_warned_at.is_none() && now >= final_warning_due(lapsed_at) {
            let id = &record.subscription_id;
            if self
                .store
                .claim_notice(id, Notice::FinalWarning, now)
                .await?
            {
                let sent = self
                    .mailer
                    .final_warning(&record, deletion_date(lapsed_at))
                    .await;
                self.settle(id, Notice::FinalWarning, now, sent).await?;
            }
        }
        Ok(())
    }

    /// A claimed notice stands if the email was sent, and is given back if it was not.
    async fn settle(&self, id: &str, notice: Notice, at: i64, sent: Result<()>) -> Result<()> {
        let Err(e) = sent else {
            return Ok(());
        };
        match self.store.release_notice(id, notice, at).await {
            Ok(()) => Err(e),
            Err(r) => Err(crate::Error(format!(
                "{e}; and the claim on the notice could not be given back: {r}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests;
