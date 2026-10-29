//! What the service needs from outside.

use klenba_protocol::{AdminInviteResponse, AdminUser};

use crate::plan::{Period, Plan};
use crate::record::{DeletionEntry, NameRequest, Pickup, ReturnCode, Subscription};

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

/// What the provider holds of the customer who subscribed: where to write, and what their
/// checkout carried with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub email: String,
    /// The username the customer chose, from the checkout's custom data.
    pub username: Option<String>,
    /// The token of a verified return code, if the customer came back to an account.
    pub return_token: Option<String>,
}

/// The payment provider: the truth about every subscription.
pub trait Provider {
    async fn subscription(&self, subscription_id: &str) -> Result<ProviderSub>;
    /// The customer's address and what the checkout carried.
    async fn checkout(&self, subscription_id: &str) -> Result<Checkout>;
}

/// What the payment provider says of a transaction, which is all the page a customer
/// returns to has to go by.
pub trait Transactions {
    /// The subscription the transaction started, or `None` while the provider has not made
    /// it yet: the customer can be back before the provider's events are.
    async fn subscription_of(&self, transaction_id: &str) -> Result<Option<String>>;
}

/// What asking for an invite came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invited {
    Created(AdminInviteResponse),
    /// The username already has an account or a pending invite.
    Taken,
}

/// The admin routes the public part may use: the provisioning token (D8). It can create
/// accounts and set quotas, and cannot disable or delete.
pub trait ProvisioningApi {
    /// An invite whose account is created with `quota_bytes`: a quota cannot be set on a
    /// user who does not exist yet.
    async fn invite(&self, username: &str, quota_bytes: Option<u64>) -> Result<Invited>;
    async fn users(&self) -> Result<Vec<AdminUser>>;
    /// Whether the server would refuse an invite for `username`: a user has it, or an
    /// invite for it is unused and unexpired. The users list does not show the second.
    async fn reserved(&self, username: &str) -> Result<bool>;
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
    /// The code that proves a returning customer controls the address on their account,
    /// valid until `expires_at` (unix seconds).
    async fn return_code(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()>;
    /// The invite code of a new customer, valid until `expires_at`.
    async fn invite(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()>;

    /// The link to choose another name, for a customer whose name was taken after they paid.
    async fn name_taken(&self, to: &str, token: &str) -> Result<()>;
}

/// The customers who paid and have no account yet because their name was taken.
pub trait NameRequests {
    async fn get(&self, subscription_id: &str) -> Result<Option<NameRequest>>;
    /// The request that holds `token`, if any.
    async fn by_token(&self, token: &str) -> Result<Option<NameRequest>>;
    /// Keeps `request` only if the subscription has none: `true` if it was kept. In one
    /// step, so that the same event handled twice at once makes one request and one token.
    async fn claim(&self, request: &NameRequest) -> Result<bool>;
    async fn mark_mailed(&self, subscription_id: &str, at: i64) -> Result<()>;
    /// Notes that the link is being mailed at `at`, unless another delivery is: `true` if
    /// this call noted it. A note made before `stale_before` belongs to a delivery that died
    /// (or was cut off before it recorded the mail as sent), and is taken over. In one step,
    /// so that the events of one purchase, which arrive together, send one mail.
    async fn claim_mailing(
        &self,
        subscription_id: &str,
        at: i64,
        stale_before: i64,
    ) -> Result<bool>;
    /// Gives the claim back, after the mail could not be sent, so that the next event tries.
    async fn release_mailing(&self, subscription_id: &str) -> Result<()>;
}

/// The invites made for first payments, kept until mailed and shown.
pub trait Pickups {
    async fn get(&self, subscription_id: &str) -> Result<Option<Pickup>>;
    /// Keeps `pickup`, replacing the subscription's other.
    async fn put(&self, pickup: &Pickup) -> Result<()>;
    /// Notes that the code is being shown on the page the customer returns to, only if it
    /// has not been: `true` if this call noted it. In one step, so that a page opened twice
    /// shows it once. A pickup that is put again keeps what was noted.
    async fn claim_shown(&self, subscription_id: &str, at: i64) -> Result<bool>;
    /// Notes that the invite is being mailed at `at`, unless another delivery is: `true` if
    /// this call noted it. A note made before `stale_before` belongs to a delivery that died
    /// (or was cut off before it recorded the mail as sent), and is taken over. In one step,
    /// so that the events of one purchase, which arrive together, send one mail.
    /// Only a pickup not yet mailed can be claimed.
    async fn claim_mailing(
        &self,
        subscription_id: &str,
        at: i64,
        stale_before: i64,
    ) -> Result<bool>;
    /// Gives the claim back, after the mail could not be sent, so that the next event tries.
    async fn release_mailing(&self, subscription_id: &str) -> Result<()>;
    /// Drops the pickups whose invite ended before `before`.
    async fn forget_before(&self, before: i64) -> Result<()>;
}

/// The codes of returning customers, and the count of requests that limits them.
pub trait Codes {
    async fn get(&self, username: &str) -> Result<Option<ReturnCode>>;
    /// Keeps `code` as the username's one code, replacing any other.
    async fn put(&self, code: &ReturnCode) -> Result<()>;
    async fn remove(&self, username: &str) -> Result<()>;
    /// Counts one more try against the username's code and returns the code as it now
    /// stands, or `None` if there is none. One step, so that tries made at the same time
    /// are all counted.
    async fn count_try(&self, username: &str) -> Result<Option<ReturnCode>>;
    /// How many requests `key` has noted at `since` or later.
    async fn requests_since(&self, key: &str, since: i64) -> Result<u32>;
    async fn note_request(&self, key: &str, at: i64) -> Result<()>;
    /// Drops the requests noted before `requests_before`, and the codes whose last step
    /// (the entering of the code, or else its issue) was before `codes_before`.
    async fn forget(&self, requests_before: i64, codes_before: i64) -> Result<()>;
}

/// The emails that must reach a customer once, however many events or passes see the lapse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The lapse began.
    LapseBegan,
    /// The last warning before the deletion.
    FinalWarning,
}

/// The records.
pub trait Store {
    /// The subscription that holds `username` and has not been deleted, if any.
    async fn live_by_username(&self, username: &str) -> Result<Option<Subscription>> {
        Ok(self
            .all()
            .await?
            .into_iter()
            .find(|r| r.username == username && r.deleted_at.is_none()))
    }
    async fn get(&self, subscription_id: &str) -> Result<Option<Subscription>>;
    /// Keeps `record` only if no record has its subscription ID and no live one has its
    /// username: `true` if it was kept. In one step, so that the same event handled twice
    /// at once makes one record. After `false`, `get` tells which it was.
    async fn claim(&self, record: &Subscription) -> Result<bool>;
    /// Drops a record that never became an account, so that its username is free.
    async fn release(&self, subscription_id: &str) -> Result<()>;
    /// Keeps `record`. The notice times (`lapse_warned_at`, `final_warned_at`) of a record
    /// that exists are left as they are, whatever `record` holds: they change only through
    /// [`Store::claim_notice`], [`Store::release_notice`] and [`Store::clear_notices`], so
    /// that a record read earlier and put later cannot undo a claim made in between.
    async fn put(&self, record: &Subscription) -> Result<()>;
    /// Notes that `notice` is being sent at `at`, only if it has not been: `true` if this
    /// call noted it. In one step, so that two events handled at once send it once.
    async fn claim_notice(&self, subscription_id: &str, notice: Notice, at: i64) -> Result<bool>;
    /// Takes back a claim made at `at`, after the email could not be sent, so that the next
    /// event or pass tries again.
    async fn release_notice(&self, subscription_id: &str, notice: Notice, at: i64) -> Result<()>;
    /// Forgets both notices, when a payment ends a lapse and a later one starts afresh.
    async fn clear_notices(&self, subscription_id: &str) -> Result<()>;
    /// Notes that the subscription's invite is being made at `at`, unless another delivery
    /// is making it: `true` if this call noted it. A note made before `stale_before` belongs
    /// to a delivery that died, and is taken over. In one step, so that two events handled at
    /// once ask the server for one invite, and a refusal from the server means a stranger
    /// has the name, not that the other event has just made the invite.
    async fn claim_invite(&self, subscription_id: &str, at: i64, stale_before: i64)
    -> Result<bool>;
    /// Gives the claim back, after the invite could not be made, so that the next event tries.
    async fn release_invite(&self, subscription_id: &str) -> Result<()>;
    /// A returning customer's new subscription takes over the account of the lapsed record
    /// `old_id` (D14): the record becomes `new`'s subscription, with its plan and address, the
    /// lapse and the notices cleared, and `attached_at` set to `at`. `true` if this call did
    /// it; `false` if the old record is not live and lapsed, holds another username, or the
    /// new subscription already has a record. In one step, so that two events handled at once
    /// attach it once, and the deletion pass sees either the lapse or the new subscription.
    async fn attach(&self, old_id: &str, new: &Subscription, at: i64) -> Result<bool>;
    /// Every record, deleted ones too.
    async fn all(&self) -> Result<Vec<Subscription>>;
    /// Appends to the deletion log, which is never rewritten.
    async fn log_deletion(&self, entry: &DeletionEntry) -> Result<()>;
}
