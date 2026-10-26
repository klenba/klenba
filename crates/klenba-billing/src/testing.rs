//! Fakes of the traits: the provider says what a test tells it, the API keeps users in
//! memory and behaves as the server does (a quota only for a user who exists, a delete only
//! of a disabled user), and everything records what was done to it.

use std::cell::RefCell;
use std::collections::BTreeMap;

use klenba_protocol::{AdminInviteResponse, AdminUser};

use crate::record::{DeletionEntry, Subscription};
use crate::traits::{
    DeletionApi, Error, Mailer, Provider, ProviderSub, ProvisioningApi, Result, Store,
};

#[derive(Default)]
pub struct FakeProvider {
    pub subs: RefCell<BTreeMap<String, ProviderSub>>,
    /// Calls fail while this is set.
    pub down: RefCell<bool>,
}

impl FakeProvider {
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
}

#[derive(Default)]
pub struct FakeApi {
    pub users: RefCell<Vec<AdminUser>>,
    /// `"disable bob"`, `"delete bob"`, `"quota bob 100"`, `"invite bob"`, in order.
    pub calls: RefCell<Vec<String>>,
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
    async fn invite(&self, username: &str) -> Result<AdminInviteResponse> {
        self.calls.borrow_mut().push(format!("invite {username}"));
        Ok(AdminInviteResponse {
            code: "0".repeat(32),
            expires_at: 0,
        })
    }

    async fn users(&self) -> Result<Vec<AdminUser>> {
        Ok(self.users.borrow().clone())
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
}

#[derive(Default)]
pub struct MemStore {
    pub records: RefCell<BTreeMap<String, Subscription>>,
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

    async fn put(&self, record: &Subscription) -> Result<()> {
        self.insert(record.clone());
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
