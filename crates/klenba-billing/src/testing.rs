//! Fakes of the traits: the provider says what a test tells it, the API keeps users in
//! memory and behaves as the server does (a quota only for a user who exists, a delete only
//! of a disabled user), and everything records what was done to it.

use std::cell::RefCell;
use std::collections::BTreeMap;

use klenba_protocol::{AdminInviteResponse, AdminUser};

use crate::record::{DeletionEntry, NameRequest, Pickup, ReturnCode, Subscription};
use crate::traits::{
    Checkout, Codes, DeletionApi, Error, Invited, Mailer, NameRequests, Notice, Pickups, Provider,
    ProviderSub, ProvisioningApi, Result, Store, Transactions,
};

#[derive(Default)]
pub struct FakeProvider {
    pub subs: RefCell<BTreeMap<String, ProviderSub>>,
    pub checkouts: RefCell<BTreeMap<String, Checkout>>,
    /// Calls fail while this is set.
    pub down: RefCell<bool>,
}

impl FakeProvider {
    pub fn set_checkout(&self, id: &str, checkout: Checkout) {
        self.checkouts.borrow_mut().insert(id.to_owned(), checkout);
    }

    pub fn set(&self, id: &str, sub: ProviderSub) {
        self.subs.borrow_mut().insert(id.to_owned(), sub);
    }
}

impl Provider for FakeProvider {
    async fn subscription(&self, id: &str) -> Result<ProviderSub> {
        if *self.down.borrow() {
            return Err(Error("the provider is down".into()));
        }
        self.subs
            .borrow()
            .get(id)
            .copied()
            .ok_or_else(|| Error(format!("the provider knows no {id}")))
    }

    async fn checkout(&self, id: &str) -> Result<Checkout> {
        if *self.down.borrow() {
            return Err(Error("the provider is down".into()));
        }
        self.checkouts
            .borrow()
            .get(id)
            .cloned()
            .ok_or_else(|| Error(format!("the provider knows no checkout of {id}")))
    }
}

#[derive(Default)]
pub struct FakeApi {
    pub users: RefCell<Vec<AdminUser>>,
    /// `"disable bob"`, `"delete bob"`, `"quota bob 100"`, `"invite bob"`, in order.
    pub calls: RefCell<Vec<String>>,
    /// The invites made and not used: the username and the quota it carries.
    pub invites: RefCell<Vec<(String, Option<u64>)>>,
    /// The time the invites made expire at.
    pub invite_expires: RefCell<i64>,
    /// Making an invite fails while this is set.
    pub invite_down: RefCell<bool>,
    /// Listing the users, or asking whether a name is reserved, fails while this is set.
    pub users_down: RefCell<bool>,
}

impl FakeApi {
    pub fn add_user(&self, username: &str, usage_bytes: u64, quota_bytes: Option<u64>) {
        self.users.borrow_mut().push(AdminUser {
            username: username.to_owned(),
            disabled: false,
            usage_bytes,
            quota_bytes,
            devices: 1,
        });
    }

    pub fn quota_of(&self, username: &str) -> Option<u64> {
        self.users
            .borrow()
            .iter()
            .find(|u| u.username == username)
            .and_then(|u| u.quota_bytes)
    }

    pub fn has_user(&self, username: &str) -> bool {
        self.users.borrow().iter().any(|u| u.username == username)
    }
}

impl ProvisioningApi for FakeApi {
    async fn invite(&self, username: &str, quota_bytes: Option<u64>) -> Result<Invited> {
        self.calls
            .borrow_mut()
            .push(format!("invite {username} {quota_bytes:?}"));
        if *self.invite_down.borrow() {
            return Err(Error("the server is down".into()));
        }
        let mut invites = self.invites.borrow_mut();
        if self.has_user(username) || invites.iter().any(|(name, _)| name == username) {
            return Ok(Invited::Taken);
        }
        invites.push((username.to_owned(), quota_bytes));
        Ok(Invited::Created(AdminInviteResponse {
            code: format!("{:032x}", invites.len()),
            expires_at: *self.invite_expires.borrow(),
        }))
    }

    async fn users(&self) -> Result<Vec<AdminUser>> {
        if *self.users_down.borrow() {
            return Err(Error("the users cannot be listed".into()));
        }
        Ok(self.users.borrow().clone())
    }

    async fn reserved(&self, username: &str) -> Result<bool> {
        if *self.users_down.borrow() {
            return Err(Error("the names cannot be asked about".into()));
        }
        Ok(self.has_user(username)
            || self
                .invites
                .borrow()
                .iter()
                .any(|(name, _)| name == username))
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) -> Result<bool> {
        self.calls
            .borrow_mut()
            .push(format!("quota {username} {quota_bytes:?}"));
        let mut users = self.users.borrow_mut();
        let Some(user) = users.iter_mut().find(|u| u.username == username) else {
            return Ok(false);
        };
        user.quota_bytes = quota_bytes;
        Ok(true)
    }
}

impl DeletionApi for FakeApi {
    async fn disable(&self, username: &str) -> Result<()> {
        self.calls.borrow_mut().push(format!("disable {username}"));
        let mut users = self.users.borrow_mut();
        let user = users
            .iter_mut()
            .find(|u| u.username == username)
            .ok_or_else(|| Error(format!("no user named {username}")))?;
        user.disabled = true;
        Ok(())
    }

    async fn delete(&self, username: &str) -> Result<()> {
        self.calls.borrow_mut().push(format!("delete {username}"));
        let mut users = self.users.borrow_mut();
        let at = users
            .iter()
            .position(|u| u.username == username)
            .ok_or_else(|| Error(format!("no user named {username}")))?;
        if !users[at].disabled {
            return Err(Error(format!("{username} is not disabled")));
        }
        users.remove(at);
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeMailer {
    /// `"lapse bob@x 1234"`, `"final bob@x 1234"`: the address and the deletion date.
    pub sent: RefCell<Vec<String>>,
    pub down: RefCell<bool>,
}

impl Mailer for FakeMailer {
    async fn lapse_began(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the mailer is down".into()));
        }
        self.sent
            .borrow_mut()
            .push(format!("lapse {} {deletes_on}", to.email));
        Ok(())
    }

    async fn final_warning(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the mailer is down".into()));
        }
        self.sent
            .borrow_mut()
            .push(format!("final {} {deletes_on}", to.email));
        Ok(())
    }

    async fn return_code(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the mailer is down".into()));
        }
        self.sent
            .borrow_mut()
            .push(format!("code {} {code} {expires_at}", to.email));
        Ok(())
    }

    async fn invite(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the mailer is down".into()));
        }
        self.sent
            .borrow_mut()
            .push(format!("invite {} {code} {expires_at}", to.email));
        Ok(())
    }

    async fn name_taken(&self, to: &str, token: &str) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the mailer is down".into()));
        }
        self.sent.borrow_mut().push(format!("name {to} {token}"));
        Ok(())
    }
}

/// Randomness that counts up from a seed, so that a test knows the code it was sent.
#[derive(Default)]
pub struct FakeRandom {
    pub next: RefCell<u8>,
}

impl crate::returning::Random for FakeRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<()> {
        let mut next = self.next.borrow_mut();
        for byte in buf {
            *byte = *next;
            *next = next.wrapping_add(1);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct MemCodes {
    pub codes: RefCell<BTreeMap<String, ReturnCode>>,
    /// `(key, time)`, one per request noted.
    pub requests: RefCell<Vec<(String, i64)>>,
}

impl Codes for MemCodes {
    async fn get(&self, username: &str) -> Result<Option<ReturnCode>> {
        Ok(self.codes.borrow().get(username).cloned())
    }

    async fn put(&self, code: &ReturnCode) -> Result<()> {
        self.codes
            .borrow_mut()
            .insert(code.username.clone(), code.clone());
        Ok(())
    }

    async fn remove(&self, username: &str) -> Result<()> {
        self.codes.borrow_mut().remove(username);
        Ok(())
    }

    async fn count_try(&self, username: &str) -> Result<Option<ReturnCode>> {
        let mut codes = self.codes.borrow_mut();
        Ok(codes.get_mut(username).map(|code| {
            code.tries += 1;
            code.clone()
        }))
    }

    async fn requests_since(&self, key: &str, since: i64) -> Result<u32> {
        let count = self
            .requests
            .borrow()
            .iter()
            .filter(|(k, at)| k == key && *at >= since)
            .count();
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    async fn note_request(&self, key: &str, at: i64) -> Result<()> {
        self.requests.borrow_mut().push((key.to_owned(), at));
        Ok(())
    }

    async fn forget(&self, requests_before: i64, codes_before: i64) -> Result<()> {
        self.requests
            .borrow_mut()
            .retain(|(_, at)| *at >= requests_before);
        self.codes
            .borrow_mut()
            .retain(|_, c| c.verified_at.unwrap_or(c.issued_at) >= codes_before);
        Ok(())
    }
}

#[derive(Default)]
pub struct MemNames {
    pub requests: RefCell<BTreeMap<String, NameRequest>>,
    /// When each link began to be mailed.
    pub mailing: RefCell<BTreeMap<String, i64>>,
}

impl NameRequests for MemNames {
    async fn get(&self, subscription_id: &str) -> Result<Option<NameRequest>> {
        Ok(self.requests.borrow().get(subscription_id).cloned())
    }

    async fn by_token(&self, token: &str) -> Result<Option<NameRequest>> {
        Ok(self
            .requests
            .borrow()
            .values()
            .find(|r| r.token == token)
            .cloned())
    }

    async fn claim(&self, request: &NameRequest) -> Result<bool> {
        let mut requests = self.requests.borrow_mut();
        if requests.contains_key(&request.subscription_id) {
            return Ok(false);
        }
        requests.insert(request.subscription_id.clone(), request.clone());
        Ok(true)
    }

    async fn mark_mailed(&self, subscription_id: &str, at: i64) -> Result<()> {
        if let Some(request) = self.requests.borrow_mut().get_mut(subscription_id) {
            request.mailed_at = Some(at);
        }
        Ok(())
    }

    async fn claim_mailing(&self, id: &str, at: i64, stale_before: i64) -> Result<bool> {
        let free = self
            .requests
            .borrow()
            .get(id)
            .is_some_and(|r| r.mailed_at.is_none());
        let mut mailing = self.mailing.borrow_mut();
        if !free || mailing.get(id).is_some_and(|began| *began >= stale_before) {
            return Ok(false);
        }
        mailing.insert(id.to_owned(), at);
        Ok(true)
    }

    async fn release_mailing(&self, id: &str) -> Result<()> {
        self.mailing.borrow_mut().remove(id);
        Ok(())
    }
}

#[derive(Default)]
pub struct MemPickups {
    pub pickups: RefCell<BTreeMap<String, Pickup>>,
    /// When each code was shown: a pickup put again keeps it.
    pub shown: RefCell<BTreeMap<String, i64>>,
    /// When each code began to be mailed: a pickup put again keeps it.
    pub mailing: RefCell<BTreeMap<String, i64>>,
    /// Keeping a pickup fails while this is set.
    pub down: RefCell<bool>,
}

impl Pickups for MemPickups {
    async fn get(&self, subscription_id: &str) -> Result<Option<Pickup>> {
        Ok(self.pickups.borrow().get(subscription_id).cloned())
    }

    async fn put(&self, pickup: &Pickup) -> Result<()> {
        if *self.down.borrow() {
            return Err(Error("the pickups cannot be written".into()));
        }
        self.pickups
            .borrow_mut()
            .insert(pickup.subscription_id.clone(), pickup.clone());
        Ok(())
    }

    async fn claim_shown(&self, subscription_id: &str, at: i64) -> Result<bool> {
        if !self.pickups.borrow().contains_key(subscription_id) {
            return Ok(false);
        }
        let mut shown = self.shown.borrow_mut();
        if shown.contains_key(subscription_id) {
            return Ok(false);
        }
        shown.insert(subscription_id.to_owned(), at);
        Ok(true)
    }

    async fn claim_mailing(&self, id: &str, at: i64, stale_before: i64) -> Result<bool> {
        let free = self
            .pickups
            .borrow()
            .get(id)
            .is_some_and(|p| p.mailed_at.is_none());
        let mut mailing = self.mailing.borrow_mut();
        if !free || mailing.get(id).is_some_and(|began| *began >= stale_before) {
            return Ok(false);
        }
        mailing.insert(id.to_owned(), at);
        Ok(true)
    }

    async fn release_mailing(&self, id: &str) -> Result<()> {
        self.mailing.borrow_mut().remove(id);
        Ok(())
    }

    async fn forget_before(&self, before: i64) -> Result<()> {
        let mut pickups = self.pickups.borrow_mut();
        pickups.retain(|_, p| p.expires_at >= before);
        self.shown
            .borrow_mut()
            .retain(|id, _| pickups.contains_key(id));
        self.mailing
            .borrow_mut()
            .retain(|id, _| pickups.contains_key(id));
        Ok(())
    }
}

/// What the provider says of transactions: the subscription each started, if it has.
#[derive(Default)]
pub struct FakeTransactions {
    pub started: RefCell<BTreeMap<String, Option<String>>>,
    /// Calls fail while this is set.
    pub down: RefCell<bool>,
}

impl Transactions for FakeTransactions {
    async fn subscription_of(&self, transaction_id: &str) -> Result<Option<String>> {
        if *self.down.borrow() {
            return Err(Error("the provider is down".into()));
        }
        self.started
            .borrow()
            .get(transaction_id)
            .cloned()
            .ok_or_else(|| Error(format!("the provider knows no {transaction_id}")))
    }
}

#[derive(Default)]
pub struct MemStore {
    pub records: RefCell<BTreeMap<String, Subscription>>,
    /// When each subscription's invite began to be made.
    pub inviting: RefCell<BTreeMap<String, i64>>,
    pub log: RefCell<Vec<DeletionEntry>>,
    /// Appending to the log fails while this is set.
    pub log_down: RefCell<bool>,
}

impl MemStore {
    pub fn insert(&self, record: Subscription) {
        self.records
            .borrow_mut()
            .insert(record.subscription_id.clone(), record);
    }

    pub fn record(&self, id: &str) -> Subscription {
        self.records.borrow()[id].clone()
    }
}

impl Store for MemStore {
    async fn get(&self, id: &str) -> Result<Option<Subscription>> {
        Ok(self.records.borrow().get(id).cloned())
    }

    async fn claim(&self, record: &Subscription) -> Result<bool> {
        let mut records = self.records.borrow_mut();
        let held = records.contains_key(&record.subscription_id)
            || records
                .values()
                .any(|r| r.username == record.username && r.deleted_at.is_none());
        if held {
            return Ok(false);
        }
        records.insert(record.subscription_id.clone(), record.clone());
        Ok(true)
    }

    async fn release(&self, id: &str) -> Result<()> {
        self.records.borrow_mut().remove(id);
        // The claim is a column of the record, and goes with it.
        self.inviting.borrow_mut().remove(id);
        Ok(())
    }

    async fn attach(&self, old_id: &str, new: &Subscription, at: i64) -> Result<bool> {
        let mut records = self.records.borrow_mut();
        let usable = records.get(old_id).is_some_and(|old| {
            old.deleted_at.is_none() && old.lapsed_at.is_some() && old.username == new.username
        });
        if !usable || records.contains_key(&new.subscription_id) {
            return Ok(false);
        }
        let Some(mut record) = records.remove(old_id) else {
            return Ok(false);
        };
        record.subscription_id = new.subscription_id.clone();
        record.email = new.email.clone();
        record.plan = new.plan;
        record.period = new.period;
        record.lapsed_at = None;
        record.lapse_warned_at = None;
        record.final_warned_at = None;
        record.attached_at = Some(at);
        records.insert(record.subscription_id.clone(), record);
        drop(records);
        self.inviting.borrow_mut().remove(old_id);
        Ok(true)
    }

    async fn put(&self, record: &Subscription) -> Result<()> {
        let mut record = record.clone();
        let mut records = self.records.borrow_mut();
        if let Some(kept) = records.get(&record.subscription_id) {
            record.lapse_warned_at = kept.lapse_warned_at;
            record.final_warned_at = kept.final_warned_at;
        }
        records.insert(record.subscription_id.clone(), record);
        Ok(())
    }

    async fn claim_notice(&self, id: &str, notice: Notice, at: i64) -> Result<bool> {
        let mut records = self.records.borrow_mut();
        let Some(record) = records.get_mut(id) else {
            return Ok(false);
        };
        let slot = match notice {
            Notice::LapseBegan => &mut record.lapse_warned_at,
            Notice::FinalWarning => &mut record.final_warned_at,
        };
        if slot.is_some() {
            return Ok(false);
        }
        *slot = Some(at);
        Ok(true)
    }

    async fn release_notice(&self, id: &str, notice: Notice, at: i64) -> Result<()> {
        if let Some(record) = self.records.borrow_mut().get_mut(id) {
            let slot = match notice {
                Notice::LapseBegan => &mut record.lapse_warned_at,
                Notice::FinalWarning => &mut record.final_warned_at,
            };
            if *slot == Some(at) {
                *slot = None;
            }
        }
        Ok(())
    }

    async fn clear_notices(&self, id: &str) -> Result<()> {
        if let Some(record) = self.records.borrow_mut().get_mut(id) {
            record.lapse_warned_at = None;
            record.final_warned_at = None;
        }
        Ok(())
    }

    async fn claim_invite(&self, id: &str, at: i64, stale_before: i64) -> Result<bool> {
        if !self.records.borrow().contains_key(id) {
            return Ok(false);
        }
        let mut inviting = self.inviting.borrow_mut();
        if inviting.get(id).is_some_and(|began| *began >= stale_before) {
            return Ok(false);
        }
        inviting.insert(id.to_owned(), at);
        Ok(true)
    }

    async fn release_invite(&self, id: &str) -> Result<()> {
        self.inviting.borrow_mut().remove(id);
        Ok(())
    }

    async fn all(&self) -> Result<Vec<Subscription>> {
        Ok(self.records.borrow().values().cloned().collect())
    }

    async fn log_deletion(&self, entry: &DeletionEntry) -> Result<()> {
        if *self.log_down.borrow() {
            return Err(Error("the log cannot be written".into()));
        }
        self.log.borrow_mut().push(entry.clone());
        Ok(())
    }
}

/// An [`Http`](crate::http::Http) that answers from a list, in order, and records what it
/// was asked: method, path and body.
#[derive(Default)]
pub struct FakeHttp {
    pub answers: RefCell<std::collections::VecDeque<crate::http::Response>>,
    pub sent: RefCell<Vec<(String, String, Option<String>)>>,
}

impl crate::http::Http for FakeHttp {
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<crate::http::Response> {
        self.sent
            .borrow_mut()
            .push((method.to_owned(), path.to_owned(), body));
        self.answers
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| Error("no answer".into()))
    }
}

/// What every [`Store`] must do, run against [`MemStore`] here and against D1 inside the
/// public Worker's tests, so the two cannot drift apart.
pub mod store_contract {
    use super::*;
    use crate::plan::{Period, Plan};

    fn check<T: PartialEq + std::fmt::Debug>(
        what: &str,
        got: T,
        want: T,
    ) -> std::result::Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: got {got:?}, wanted {want:?}"))
        }
    }

    fn fail(e: Error) -> String {
        e.0
    }

    /// Runs on a store with no records.
    pub async fn run<S: Store>(store: &S) -> std::result::Result<(), String> {
        check(
            "an unknown record",
            store.get("sub_a").await.map_err(fail)?,
            None,
        )?;

        let mut a = Subscription::new(
            "sub_a",
            "ana",
            "ana@example.com",
            Plan::Gb500,
            Period::Yearly,
        );
        store.put(&a).await.map_err(fail)?;
        check(
            "a record put",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        a.lapsed_at = Some(1_800_000_000);
        a.last_usage_bytes = 123_456_789_012;
        a.plan = Plan::Tb1;
        store.put(&a).await.map_err(fail)?;
        check(
            "a record put again",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        // An invite is claimed by one caller at a time; a claim that is old is taken over, a
        // given-back one is free, and a put does not touch it.
        let claim = |at: i64, stale_before: i64| store.claim_invite("sub_a", at, stale_before);
        check(
            "the first invite claim",
            claim(1_000, 0).await.map_err(fail)?,
            true,
        )?;
        check(
            "a second invite claim",
            claim(1_010, 900).await.map_err(fail)?,
            false,
        )?;
        check(
            "an invite claim of an unknown record",
            store.claim_invite("sub_none", 1, 0).await.map_err(fail)?,
            false,
        )?;
        store.put(&a).await.map_err(fail)?;
        check(
            "an invite claim after a put",
            claim(1_020, 900).await.map_err(fail)?,
            false,
        )?;
        check(
            "a stale invite claim",
            claim(2_000, 1_500).await.map_err(fail)?,
            true,
        )?;
        store.release_invite("sub_a").await.map_err(fail)?;
        check(
            "an invite claim after a release",
            claim(2_010, 1_500).await.map_err(fail)?,
            true,
        )?;
        store.release_invite("sub_a").await.map_err(fail)?;

        // A returning customer's subscription takes over a lapsed record (D14), once, and
        // only the lapsed record of its own username.
        let mut old = Subscription::new(
            "sub_old",
            "olga",
            "old@example.com",
            Plan::Gb100,
            Period::Monthly,
        );
        old.lapsed_at = Some(10);
        old.lapse_warned_at = Some(11);
        check(
            "the lapsed record is kept",
            store.claim(&old).await.map_err(fail)?,
            true,
        )?;
        let new = Subscription::new(
            "sub_new",
            "olga",
            "new@example.com",
            Plan::Gb500,
            Period::Yearly,
        );
        let other = Subscription::new(
            "sub_new",
            "someone",
            "new@example.com",
            Plan::Gb500,
            Period::Yearly,
        );
        check(
            "an attach under another username",
            store.attach("sub_old", &other, 77).await.map_err(fail)?,
            false,
        )?;
        check(
            "an attach to a record that is not lapsed",
            store.attach("sub_a", &new, 77).await.map_err(fail)?,
            false,
        )?;
        check(
            "an attach",
            store.attach("sub_old", &new, 77).await.map_err(fail)?,
            true,
        )?;
        check(
            "the old record is gone",
            store.get("sub_old").await.map_err(fail)?,
            None,
        )?;
        let attached = store
            .get("sub_new")
            .await
            .map_err(fail)?
            .ok_or("no attached record")?;
        check(
            "the attached record",
            (
                attached.username.as_str(),
                attached.email.as_str(),
                attached.plan,
                attached.period,
                attached.lapsed_at,
                attached.lapse_warned_at,
                attached.attached_at,
            ),
            (
                "olga",
                "new@example.com",
                Plan::Gb500,
                Period::Yearly,
                None,
                None,
                Some(77),
            ),
        )?;
        check(
            "an attach again",
            store.attach("sub_old", &new, 78).await.map_err(fail)?,
            false,
        )?;
        store.put(&attached).await.map_err(fail)?;
        check(
            "a put keeps the attach",
            store
                .get("sub_new")
                .await
                .map_err(fail)?
                .map(|r| r.attached_at),
            Some(Some(77)),
        )?;
        store.release("sub_new").await.map_err(fail)?;

        // A notice is claimed once, by one caller, and a put cannot undo the claim.
        let lapse = Notice::LapseBegan;
        check(
            "the first claim",
            store
                .claim_notice("sub_a", lapse, 1_800_000_100)
                .await
                .map_err(fail)?,
            true,
        )?;
        check(
            "a second claim",
            store
                .claim_notice("sub_a", lapse, 1_800_000_200)
                .await
                .map_err(fail)?,
            false,
        )?;
        check(
            "a claim of an unknown record",
            store
                .claim_notice("sub_none", lapse, 1)
                .await
                .map_err(fail)?,
            false,
        )?;
        store.put(&a).await.map_err(fail)?;
        a.lapse_warned_at = Some(1_800_000_100);
        check(
            "a put after a claim",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;
        // Another claim's release does not take this one back; this one's does.
        store
            .release_notice("sub_a", lapse, 7)
            .await
            .map_err(fail)?;
        check(
            "a release of another time",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;
        store
            .release_notice("sub_a", lapse, 1_800_000_100)
            .await
            .map_err(fail)?;
        a.lapse_warned_at = None;
        check(
            "a release",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;
        for notice in [lapse, Notice::FinalWarning] {
            check(
                "a claim after a release",
                store
                    .claim_notice("sub_a", notice, 1_805_000_000)
                    .await
                    .map_err(fail)?,
                true,
            )?;
        }
        store.clear_notices("sub_a").await.map_err(fail)?;
        check(
            "the notices cleared",
            store.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        let mut b = Subscription::new(
            "sub_b",
            "bob",
            "bob@example.com",
            Plan::Gb100,
            Period::Monthly,
        );
        store.put(&b).await.map_err(fail)?;
        check(
            "all, by ID",
            store.all().await.map_err(fail)?,
            vec![a.clone(), b.clone()],
        )?;

        // A deleted account's name is free again: a new subscription may take it.
        a.deleted_at = Some(1_810_000_000);
        store.put(&a).await.map_err(fail)?;
        let c = Subscription::new(
            "sub_c",
            "ana",
            "ana@example.com",
            Plan::Gb100,
            Period::Monthly,
        );
        store.put(&c).await.map_err(fail)?;
        check(
            "all, with a reused name",
            store.all().await.map_err(fail)?.len(),
            3,
        )?;
        check(
            "the live record of a reused name",
            store.live_by_username("ana").await.map_err(fail)?,
            Some(c.clone()),
        )?;
        check(
            "the live record of another name",
            store.live_by_username("bob").await.map_err(fail)?,
            Some(b.clone()),
        )?;
        check(
            "the live record of an unknown name",
            store.live_by_username("zed").await.map_err(fail)?,
            None,
        )?;
        b.deleted_at = None;

        store
            .log_deletion(&DeletionEntry {
                username: "ana".into(),
                subscription_id: "sub_a".into(),
                deleted_at: 1_810_000_000,
                usage_bytes: 123_456_789_012,
                plan: Plan::Tb1,
            })
            .await
            .map_err(fail)?;

        // Claiming: one claim of a subscription, one live claim of a name.
        let x = Subscription::new(
            "sub_x",
            "xena",
            "xena@example.com",
            Plan::Gb500,
            Period::Monthly,
        );
        check("a first claim", store.claim(&x).await.map_err(fail)?, true)?;
        check(
            "the claim is the record",
            store.get("sub_x").await.map_err(fail)?,
            Some(x.clone()),
        )?;
        check(
            "the same claim again",
            store.claim(&x).await.map_err(fail)?,
            false,
        )?;
        let mut other = x.clone();
        other.email = "other@example.com".into();
        check(
            "the same subscription with other details",
            store.claim(&other).await.map_err(fail)?,
            false,
        )?;
        check(
            "the first claim is untouched",
            store.get("sub_x").await.map_err(fail)?,
            Some(x.clone()),
        )?;
        let y = Subscription::new(
            "sub_y",
            "xena",
            "y@example.com",
            Plan::Gb100,
            Period::Monthly,
        );
        check(
            "another subscription for a held name",
            store.claim(&y).await.map_err(fail)?,
            false,
        )?;
        check(
            "the one refused is not kept",
            store.get("sub_y").await.map_err(fail)?,
            None,
        )?;
        store.release("sub_x").await.map_err(fail)?;
        check(
            "a released claim",
            store.get("sub_x").await.map_err(fail)?,
            None,
        )?;
        store.release("sub_x").await.map_err(fail)?;
        check(
            "the name is free again",
            store.claim(&y).await.map_err(fail)?,
            true,
        )?;
        let mut closed = y.clone();
        closed.deleted_at = Some(1_810_000_000);
        store.put(&closed).await.map_err(fail)?;
        let z = Subscription::new("sub_z", "xena", "z@example.com", Plan::Tb1, Period::Yearly);
        check(
            "a name whose account was deleted",
            store.claim(&z).await.map_err(fail)?,
            true,
        )?;
        Ok(())
    }
}

/// What every [`Codes`] must do, run against [`MemCodes`] here and against D1 inside the
/// public Worker's tests.
pub mod codes_contract {
    use super::*;

    fn check<T: PartialEq + std::fmt::Debug>(
        what: &str,
        got: T,
        want: T,
    ) -> std::result::Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: got {got:?}, wanted {want:?}"))
        }
    }

    fn fail(e: Error) -> String {
        e.0
    }

    fn code(username: &str, issued_at: i64) -> ReturnCode {
        ReturnCode {
            username: username.to_owned(),
            email: format!("{username}@example.com"),
            code: "ABCDEFGH".to_owned(),
            issued_at,
            tries: 0,
            token: None,
            verified_at: None,
        }
    }

    /// Runs on a store with no codes and no requests.
    pub async fn run<C: Codes>(codes: &C) -> std::result::Result<(), String> {
        check("no code", codes.get("ana").await.map_err(fail)?, None)?;
        check(
            "a try on no code",
            codes.count_try("ana").await.map_err(fail)?,
            None,
        )?;

        let mut ana = code("ana", 1_000);
        codes.put(&ana).await.map_err(fail)?;
        check(
            "a code put",
            codes.get("ana").await.map_err(fail)?,
            Some(ana.clone()),
        )?;

        for n in 1..=3 {
            let counted = codes.count_try("ana").await.map_err(fail)?;
            ana.tries = n;
            check("a try counted", counted, Some(ana.clone()))?;
        }
        check(
            "tries kept",
            codes.get("ana").await.map_err(fail)?,
            Some(ana.clone()),
        )?;

        // A new code replaces the old, tries and all.
        let fresh = code("ana", 2_000);
        codes.put(&fresh).await.map_err(fail)?;
        check(
            "a code replaced",
            codes.get("ana").await.map_err(fail)?,
            Some(fresh.clone()),
        )?;

        let mut verified = fresh.clone();
        verified.token = Some("TOKEN".to_owned());
        verified.verified_at = Some(2_100);
        codes.put(&verified).await.map_err(fail)?;
        check(
            "a verified code",
            codes.get("ana").await.map_err(fail)?,
            Some(verified.clone()),
        )?;

        codes.put(&code("bob", 1_500)).await.map_err(fail)?;
        codes.remove("bob").await.map_err(fail)?;
        check(
            "a code removed",
            codes.get("bob").await.map_err(fail)?,
            None,
        )?;
        codes.remove("bob").await.map_err(fail)?;

        for at in [100, 200, 300] {
            codes.note_request("user:ana", at).await.map_err(fail)?;
        }
        codes.note_request("user:bob", 250).await.map_err(fail)?;
        check(
            "requests of a key",
            codes.requests_since("user:ana", 0).await.map_err(fail)?,
            3,
        )?;
        check(
            "requests since a time, inclusive",
            codes.requests_since("user:ana", 200).await.map_err(fail)?,
            2,
        )?;
        check(
            "requests of another key",
            codes.requests_since("user:bob", 0).await.map_err(fail)?,
            1,
        )?;
        check(
            "requests of no key",
            codes.requests_since("user:cy", 0).await.map_err(fail)?,
            0,
        )?;

        // Forgetting drops old requests and codes, and keeps a code by when it was
        // entered, not when it was issued.
        codes.put(&code("old", 500)).await.map_err(fail)?;
        codes.forget(250, 1_000).await.map_err(fail)?;
        check(
            "requests kept",
            codes.requests_since("user:ana", 0).await.map_err(fail)?,
            1,
        )?;
        check(
            "requests of another key kept",
            codes.requests_since("user:bob", 0).await.map_err(fail)?,
            1,
        )?;
        check(
            "an old code dropped",
            codes.get("old").await.map_err(fail)?,
            None,
        )?;
        check(
            "a code entered after the line kept",
            codes.get("ana").await.map_err(fail)?,
            Some(verified.clone()),
        )?;
        codes.forget(0, 2_101).await.map_err(fail)?;
        check(
            "a code entered before the line dropped",
            codes.get("ana").await.map_err(fail)?,
            None,
        )?;
        Ok(())
    }
}

/// What every [`Pickups`] must do, run against [`MemPickups`] here and against D1 inside
/// the public Worker's tests.
pub mod pickups_contract {
    use super::*;

    fn check<T: PartialEq + std::fmt::Debug>(
        what: &str,
        got: T,
        want: T,
    ) -> std::result::Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: got {got:?}, wanted {want:?}"))
        }
    }

    fn fail(e: Error) -> String {
        e.0
    }

    fn pickup(id: &str, expires_at: i64) -> Pickup {
        Pickup {
            subscription_id: id.to_owned(),
            username: format!("user_{id}"),
            code: "0123456789abcdef0123456789abcdef".to_owned(),
            expires_at,
            mailed_at: None,
        }
    }

    /// Runs on a store with no pickups.
    pub async fn run<K: Pickups>(pickups: &K) -> std::result::Result<(), String> {
        check("no pickup", pickups.get("sub_a").await.map_err(fail)?, None)?;

        let mut a = pickup("sub_a", 2_000);
        pickups.put(&a).await.map_err(fail)?;
        check(
            "a pickup put",
            pickups.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        a.mailed_at = Some(1_500);
        pickups.put(&a).await.map_err(fail)?;
        check(
            "a pickup put again",
            pickups.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        pickups.put(&pickup("sub_b", 1_000)).await.map_err(fail)?;
        // The code is shown once, and a pickup put again does not show it again.
        check(
            "a claim of an unknown pickup",
            pickups.claim_shown("sub_none", 1).await.map_err(fail)?,
            false,
        )?;
        check(
            "the first claim to show",
            pickups.claim_shown("sub_a", 1_400).await.map_err(fail)?,
            true,
        )?;
        check(
            "a second claim to show",
            pickups.claim_shown("sub_a", 1_450).await.map_err(fail)?,
            false,
        )?;
        pickups.put(&a).await.map_err(fail)?;
        check(
            "a claim after a put",
            pickups.claim_shown("sub_a", 1_460).await.map_err(fail)?,
            false,
        )?;
        // A mail is claimed by one caller at a time, only while it is not sent: an old claim
        // is taken over, a given-back one is free, and a mail already sent is not claimed.
        let claim = |at: i64, stale_before: i64| pickups.claim_mailing("sub_b", at, stale_before);
        check(
            "a mailing claim of an unknown record",
            pickups
                .claim_mailing("sub_none", 1, 0)
                .await
                .map_err(fail)?,
            false,
        )?;
        check(
            "a mailing claim of a mail sent",
            pickups
                .claim_mailing("sub_a", 1_000, 0)
                .await
                .map_err(fail)?,
            false,
        )?;
        check(
            "the first mailing claim",
            claim(1_000, 0).await.map_err(fail)?,
            true,
        )?;
        check(
            "a second mailing claim",
            claim(1_010, 900).await.map_err(fail)?,
            false,
        )?;
        check(
            "a stale mailing claim",
            claim(2_000, 1_500).await.map_err(fail)?,
            true,
        )?;
        pickups.release_mailing("sub_b").await.map_err(fail)?;
        check(
            "a mailing claim after a release",
            claim(2_010, 1_500).await.map_err(fail)?,
            true,
        )?;
        pickups.release_mailing("sub_b").await.map_err(fail)?;
        pickups.forget_before(1_500).await.map_err(fail)?;
        check(
            "an ended invite forgotten",
            pickups.get("sub_b").await.map_err(fail)?,
            None,
        )?;
        check(
            "a live invite kept",
            pickups.get("sub_a").await.map_err(fail)?,
            Some(a),
        )?;
        pickups.forget_before(2_001).await.map_err(fail)?;
        check(
            "the last forgotten",
            pickups.get("sub_a").await.map_err(fail)?,
            None,
        )?;
        Ok(())
    }
}

/// What every [`NameRequests`] must do, run against [`MemNames`] here and against D1
/// inside the public Worker's tests.
pub mod names_contract {
    use super::*;

    fn check<T: PartialEq + std::fmt::Debug>(
        what: &str,
        got: T,
        want: T,
    ) -> std::result::Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: got {got:?}, wanted {want:?}"))
        }
    }

    fn fail(e: Error) -> String {
        e.0
    }

    fn request(id: &str, token: &str) -> NameRequest {
        NameRequest {
            subscription_id: id.to_owned(),
            email: format!("{id}@example.com"),
            token: token.to_owned(),
            created_at: 1_000,
            mailed_at: None,
        }
    }

    /// Runs on a store with no requests.
    pub async fn run<N: NameRequests>(names: &N) -> std::result::Result<(), String> {
        check("none", names.get("sub_a").await.map_err(fail)?, None)?;
        check(
            "no token",
            names.by_token("TOKENA").await.map_err(fail)?,
            None,
        )?;

        let a = request("sub_a", "TOKENA");
        check("a first claim", names.claim(&a).await.map_err(fail)?, true)?;
        check(
            "the request kept",
            names.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;
        check(
            "found by its token",
            names.by_token("TOKENA").await.map_err(fail)?,
            Some(a.clone()),
        )?;

        // A second delivery makes no second request, and its token is not kept.
        let again = request("sub_a", "TOKENB");
        check(
            "a second claim",
            names.claim(&again).await.map_err(fail)?,
            false,
        )?;
        check(
            "the first token stands",
            names.get("sub_a").await.map_err(fail)?,
            Some(a.clone()),
        )?;
        check(
            "the second token is nothing",
            names.by_token("TOKENB").await.map_err(fail)?,
            None,
        )?;

        let b = request("sub_b", "TOKENC");
        check(
            "another subscription",
            names.claim(&b).await.map_err(fail)?,
            true,
        )?;

        names.mark_mailed("sub_a", 1_500).await.map_err(fail)?;
        let mut mailed = a;
        mailed.mailed_at = Some(1_500);
        check(
            "marked mailed",
            names.get("sub_a").await.map_err(fail)?,
            Some(mailed),
        )?;
        check(
            "the other untouched",
            names.get("sub_b").await.map_err(fail)?,
            Some(b),
        )?;
        // A mail is claimed by one caller at a time, only while it is not sent: an old claim
        // is taken over, a given-back one is free, and a mail already sent is not claimed.
        let claim = |at: i64, stale_before: i64| names.claim_mailing("sub_b", at, stale_before);
        check(
            "a mailing claim of an unknown record",
            names.claim_mailing("sub_none", 1, 0).await.map_err(fail)?,
            false,
        )?;
        check(
            "a mailing claim of a mail sent",
            names.claim_mailing("sub_a", 1_000, 0).await.map_err(fail)?,
            false,
        )?;
        check(
            "the first mailing claim",
            claim(1_000, 0).await.map_err(fail)?,
            true,
        )?;
        check(
            "a second mailing claim",
            claim(1_010, 900).await.map_err(fail)?,
            false,
        )?;
        check(
            "a stale mailing claim",
            claim(2_000, 1_500).await.map_err(fail)?,
            true,
        )?;
        names.release_mailing("sub_b").await.map_err(fail)?;
        check(
            "a mailing claim after a release",
            claim(2_010, 1_500).await.map_err(fail)?,
            true,
        )?;
        names.release_mailing("sub_b").await.map_err(fail)?;
        names.mark_mailed("sub_none", 1).await.map_err(fail)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn the_in_memory_store_keeps_the_contract() {
        super::store_contract::run(&super::MemStore::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_in_memory_codes_keep_the_contract() {
        super::codes_contract::run(&super::MemCodes::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_in_memory_pickups_keep_the_contract() {
        super::pickups_contract::run(&super::MemPickups::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_in_memory_names_keep_the_contract() {
        super::names_contract::run(&super::MemNames::default())
            .await
            .unwrap();
    }
}
