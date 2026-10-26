//! What the service needs from outside.

use klenba_protocol::{AdminInviteResponse, AdminUser};

use crate::plan::{Period, Plan};
use crate::record::{DeletionEntry, Subscription};

/// A failed call to something outside. Only the text is kept, and never a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// A subscription as the payment provider reports it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSub {
    pub plan: Plan,
    pub period: Period,
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Paid up, or within a paid term.
    Active,
    /// A charge failed and the provider will try again: not a lapse (D5).
    Retrying,
    /// Cancelled, or the provider stopped retrying. The paid term ends at `effective_at`
    /// (unix seconds): later than now for a yearly plan cancelled in month 3, now or past
    /// for a cancellation at once.
    Cancelled { effective_at: i64 },
}

/// The payment provider: the truth about every subscription.
pub trait Provider {
    async fn subscription(&self, subscription_id: &str) -> Result<ProviderSub>;
}

/// The admin routes the public part may use: the provisioning token (D8). It can create
/// accounts and set quotas, and cannot disable or delete.
pub trait ProvisioningApi {
    /// An invite whose account is created with `quota_bytes`: a quota cannot be set on a
    /// user who does not exist yet.
    async fn invite(&self, username: &str, quota_bytes: Option<u64>)
    -> Result<AdminInviteResponse>;
    async fn users(&self) -> Result<Vec<AdminUser>>;
    /// `Ok(false)`: no such user yet, as with an invite not yet used to sign up.
    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) -> Result<bool>;
}

/// The admin routes the deletion job may use: the deletion token (D8).
pub trait DeletionApi {
    async fn disable(&self, username: &str) -> Result<()>;
    async fn delete(&self, username: &str) -> Result<()>;
}

/// The emails the service sends, apart from the provider's receipts.
pub trait Mailer {
    /// A lapse began: the data will be deleted on `deletes_on` (unix seconds).
    async fn lapse_began(&self, to: &Subscription, deletes_on: i64) -> Result<()>;
    /// The last warning, before the deletion.
    async fn final_warning(&self, to: &Subscription, deletes_on: i64) -> Result<()>;
}

/// The records.
pub trait Store {
    async fn get(&self, subscription_id: &str) -> Result<Option<Subscription>>;
    async fn put(&self, record: &Subscription) -> Result<()>;
    /// Every record, deleted ones too.
    async fn all(&self) -> Result<Vec<Subscription>>;
    /// Appends to the deletion log, which is never rewritten.
    async fn log_deletion(&self, entry: &DeletionEntry) -> Result<()>;
}
