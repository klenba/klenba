//! The hosted service's rules (the `hosted-service` change): what a subscription's state
//! does to an account's quota, when a lapse begins, and when a lapsed account is deleted.
//!
//! It is written against traits, as `klenba-rules` is against its stores, and does no
//! I/O itself: [`Provider`] is the payment provider (Paddle), [`ProvisioningApi`] and
//! [`DeletionApi`] are the server's admin routes with their two credentials (D8),
//! [`Mailer`] sends the emails and [`Store`] keeps the records. The Workers supply the real
//! ones; [`testing`] has fakes.
//!
//! The split follows the credentials: [`lapse`] needs only the provisioning API and can
//! never delete; [`deletion`] needs only the deletion API and never sets a quota.

// The Workers run on one thread, so the futures need not be `Send`.
#![allow(async_fn_in_trait)]

pub mod checkout;
#[cfg(feature = "cloudflare")]
pub mod cloudflare;
pub mod deletion;
pub mod http;
pub mod lapse;
pub mod mail;
pub mod paddle;
pub mod payments;
pub mod plan;
pub mod record;
pub mod returning;
pub mod signature;
pub mod traits;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use plan::{Period, Plan};
pub use record::{DeletionEntry, NameRequest, Pickup, ReturnCode, Subscription};
pub use traits::{
    Checkout, Codes, DeletionApi, Error, Invited, Mailer, Notice, Pickups, Provider, ProviderSub,
    ProvisioningApi, Result, Status, Store, Transactions,
};

/// Seconds in a day.
pub const DAY: i64 = 24 * 60 * 60;

/// How long a lapsed account is kept before it is deleted.
pub const GRACE_DAYS: i64 = 60;

/// The last warning goes out this long before the deletion, at the latest.
pub const FINAL_WARNING_DAYS: i64 = 7;
