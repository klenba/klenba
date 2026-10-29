//! What the service keeps: one record per subscription, and a log of deletions that
//! outlives the accounts.

use serde::{Deserialize, Serialize};

use crate::plan::{Period, Plan};

/// One subscription and the account it pays for. The payment provider is the truth about
/// the subscription's state (D3): this record holds what the provider does not know (the
/// username, the lapse, the emails sent) and the plan last applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    /// The provider's ID for the subscription.
    pub subscription_id: String,
    pub username: String,
    /// Where the invite and the warnings go.
    pub email: String,
    pub plan: Plan,
    pub period: Period,
    /// When the lapse began, if one is under way: unix seconds.
    pub lapsed_at: Option<i64>,
    /// When the email that a lapse began was sent.
    pub lapse_warned_at: Option<i64>,
    /// When the last warning before the deletion was sent.
    pub final_warned_at: Option<i64>,
    /// The account's usage when last read, for the deletion log: the deletion job cannot
    /// read it, as its credential does not open the users list.
    pub last_usage_bytes: u64,
    /// When the account was deleted. A deleted record is kept, and acted on no more.
    pub deleted_at: Option<i64>,
    /// When a returning customer's new subscription took over this record's account (D14).
    /// The account exists, so no invite is made for it.
    pub attached_at: Option<i64>,
}

impl Subscription {
    pub fn new(
        subscription_id: &str,
        username: &str,
        email: &str,
        plan: Plan,
        period: Period,
    ) -> Subscription {
        Subscription {
            subscription_id: subscription_id.to_owned(),
            username: username.to_owned(),
            email: email.to_owned(),
            plan,
            period,
            lapsed_at: None,
            lapse_warned_at: None,
            final_warned_at: None,
            last_usage_bytes: 0,
            deleted_at: None,
            attached_at: None,
        }
    }
}

/// One deletion, appended to the log that is kept after the account (D7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionEntry {
    pub username: String,
    pub subscription_id: String,
    /// Unix seconds.
    pub deleted_at: i64,
    pub usage_bytes: u64,
    pub plan: Plan,
}

/// A code sent to the address on a lapsed account, to prove that the person returning to
/// it controls that address (D14). One per username: asking again replaces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnCode {
    pub username: String,
    /// Where the code was sent.
    pub email: String,
    pub code: String,
    pub issued_at: i64,
    /// Tries made against the code, right or wrong.
    pub tries: u32,
    /// Once the code was entered right: what the checkout carries to show it.
    pub token: Option<String>,
    pub verified_at: Option<i64>,
}

/// The invite made for a first payment, kept until the customer has it by email and on the
/// page they return to (D12). The code is a secret until it is used: it is kept for the
/// invite's own life and cleared when that ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pickup {
    pub subscription_id: String,
    pub username: String,
    pub code: String,
    /// When the invite stops working: unix seconds.
    pub expires_at: i64,
    /// When the email that carries the code was sent.
    pub mailed_at: Option<i64>,
}

/// A customer who has paid for a name that was taken before their payment made an account
/// (D15): they choose another with `token`, which only they have, from the page they
/// return to or from the link in the email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameRequest {
    pub subscription_id: String,
    /// Where the link goes, and where the invite goes once a name is chosen.
    pub email: String,
    pub token: String,
    pub created_at: i64,
    /// When the email that carries the link was sent.
    pub mailed_at: Option<i64>,
}
