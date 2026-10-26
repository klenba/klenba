//! Deleting an account that has been lapsed for 60 days (the `hosted-billing` spec:
//! "Deletion after the grace period"). Needs only the deletion API (D8), so it never sets
//! a quota, and re-reads the provider before every deletion (D7).

use crate::lapse::{deletion_date, paid_for};
use crate::record::{DeletionEntry, Subscription};
use crate::traits::{DeletionApi, Provider, Result, Store};
use crate::{DAY, FINAL_WARNING_DAYS};

/// Why a lapsed account was not deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// The grace period has not ended.
    NotDue,
    /// The last warning was not sent, or not 7 days ago.
    NotWarned,
    /// The provider says the subscription is paid for, whatever the record says.
    PaidFor,
    /// The customer returned while the pass ran: the record is no longer lapsed, or no
    /// longer holds the username.
    Returned,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub deleted: Vec<String>,
    /// Dry run: what would have been deleted.
    pub would_delete: Vec<String>,
    pub skipped: Vec<(String, Skip)>,
    /// A call about this account failed, and it was left as it was.
    pub failed: Vec<(String, crate::Error)>,
}

pub struct Deletion<'a, P, A, S> {
    pub provider: &'a P,
    pub api: &'a A,
    pub store: &'a S,
}

impl<P: Provider, A: DeletionApi, S: Store> Deletion<'_, P, A, S> {
    /// The daily pass. With `dry_run`, it reports what it would delete and changes
    /// nothing, not even the log. An error from the store ends the pass: nothing more is
    /// deleted once the log cannot be written.
    pub async fn run(&self, now: i64, dry_run: bool) -> Result<Report> {
        let mut report = Report::default();
        for mut record in self.store.all().await? {
            let Some(lapsed_at) = record.lapsed_at else {
                continue;
            };
            if record.deleted_at.is_some() {
                continue;
            }
            let id = record.subscription_id.clone();
            if now < deletion_date(lapsed_at) {
                report.skipped.push((id, Skip::NotDue));
                continue;
            }
            // The warning must have gone out a week before, not merely before the pass.
            match record.final_warned_at {
                Some(at) if at <= now - FINAL_WARNING_DAYS * DAY => {}
                _ => {
                    report.skipped.push((id, Skip::NotWarned));
                    continue;
                }
            }
            let sub = match self.provider.subscription(&id).await {
                Ok(sub) => sub,
                Err(e) => {
                    report.failed.push((id, e));
                    continue;
                }
            };
            if paid_for(&sub, now) {
                report.skipped.push((id, Skip::PaidFor));
                continue;
            }
            // The list was read when the pass began and the provider just now: a customer
            // may have returned since (D14), so the record is read once more, last before
            // anything is disabled. It must still be lapsed, and still hold the name.
            match self.still_lapsed(&record).await {
                Ok(true) => {}
                Ok(false) => {
                    report.skipped.push((id, Skip::Returned));
                    continue;
                }
                Err(e) => {
                    report.failed.push((id, e));
                    continue;
                }
            }
            if dry_run {
                report.would_delete.push(id);
                continue;
            }
            // Disabled first, as the server requires. The log comes before the delete, so
            // no deletion can happen unseen: it records an attempt, and an attempt that
            // fails is tried and logged again by the next pass.
            if let Err(e) = self.api.disable(&record.username).await {
                report.failed.push((id, e));
                continue;
            }
            self.store
                .log_deletion(&DeletionEntry {
                    username: record.username.clone(),
                    subscription_id: id.clone(),
                    deleted_at: now,
                    usage_bytes: record.last_usage_bytes,
                    plan: record.plan,
                })
                .await?;
            if let Err(e) = self.api.delete(&record.username).await {
                report.failed.push((id, e));
                continue;
            }
            record.deleted_at = Some(now);
            self.store.put(&record).await?;
            report.deleted.push(id);
        }
        Ok(report)
    }
}

impl<P: Provider, A: DeletionApi, S: Store> Deletion<'_, P, A, S> {
    /// Whether the record as the store holds it now is still lapsed and not deleted, and
    /// still the live holder of its username: a returning customer's first payment closes
    /// the old record and gives the name to the new subscription.
    async fn still_lapsed(&self, seen: &Subscription) -> Result<bool> {
        let Some(now) = self.store.get(&seen.subscription_id).await? else {
            return Ok(false);
        };
        if now.lapsed_at.is_none() || now.deleted_at.is_some() {
            return Ok(false);
        }
        let holder = self.store.live_by_username(&now.username).await?;
        Ok(holder.is_some_and(|h| h.subscription_id == now.subscription_id))
    }
}

#[cfg(test)]
mod tests;
