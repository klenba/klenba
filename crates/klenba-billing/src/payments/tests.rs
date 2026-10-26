use super::*;
use crate::plan::{Period, Plan};
use crate::testing::{FakeApi, FakeMailer, FakeProvider, MemPickups, MemStore};
use crate::traits::{Checkout, ProviderSub};

const NOW: i64 = 1_800_000_000;
const ID: &str = "sub_1";
const EXPIRES: i64 = NOW + 7 * 86_400;

struct World {
    provider: FakeProvider,
    api: FakeApi,
    store: MemStore,
    pickups: MemPickups,
    mailer: FakeMailer,
}

impl World {
    /// `ana` has paid for the 500 GB plan, monthly.
    fn new() -> World {
        let w = World {
            provider: FakeProvider::default(),
            api: FakeApi::default(),
            store: MemStore::default(),
            pickups: MemPickups::default(),
            mailer: FakeMailer::default(),
        };
        *w.api.invite_expires.borrow_mut() = EXPIRES;
        w.subscribe(ID, "ana", Plan::Gb500, Period::Monthly, Status::Active);
        w
    }

    fn subscribe(&self, id: &str, username: &str, plan: Plan, period: Period, status: Status) {
        self.provider.set(
            id,
            ProviderSub {
                plan,
                period,
                status,
            },
        );
        self.provider.set_checkout(
            id,
            Checkout {
                email: format!("{username}@example.com"),
                username: Some(username.to_owned()),
                return_token: None,
            },
        );
    }

    fn payment(&self) -> FirstPayment<'_, FakeProvider, FakeApi, MemStore, MemPickups, FakeMailer> {
        FirstPayment {
            provider: &self.provider,
            api: &self.api,
            store: &self.store,
            pickups: &self.pickups,
            mailer: &self.mailer,
        }
    }

    fn invites(&self) -> Vec<(String, Option<u64>)> {
        self.api.invites.borrow().clone()
    }

    fn mails(&self) -> Vec<String> {
        self.mailer.sent.borrow().clone()
    }
}

#[tokio::test]
async fn a_first_payment_makes_an_invite_with_the_plans_quota_and_mails_the_code() {
    let w = World::new();
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );

    assert_eq!(w.invites(), [("ana".to_owned(), Some(500_000_000_000))]);
    let code = format!("{:032x}", 1);
    assert_eq!(
        w.mails(),
        [format!("invite ana@example.com {code} {EXPIRES}")]
    );
    let record = w.store.record(ID);
    assert_eq!(
        (
            record.username.as_str(),
            record.email.as_str(),
            record.plan,
            record.period
        ),
        ("ana", "ana@example.com", Plan::Gb500, Period::Monthly)
    );
    assert_eq!(record.lapsed_at, None);
    let pickup = w.pickups.pickups.borrow()[ID].clone();
    assert_eq!(
        pickup,
        Pickup {
            subscription_id: ID.into(),
            username: "ana".into(),
            code,
            expires_at: EXPIRES,
            mailed_at: Some(NOW),
        }
    );
}

#[tokio::test]
async fn each_plan_gives_its_own_quota() {
    for (plan, quota) in [
        (Plan::Gb100, 100_000_000_000),
        (Plan::Gb500, 500_000_000_000),
        (Plan::Tb1, 1_000_000_000_000),
    ] {
        let w = World::new();
        w.subscribe(ID, "ana", plan, Period::Yearly, Status::Active);
        w.payment().handle(ID, NOW).await.unwrap();
        assert_eq!(w.invites(), [("ana".to_owned(), Some(quota))]);
    }
}

#[tokio::test]
async fn the_same_event_twice_makes_one_invite_and_one_mail() {
    let w = World::new();
    for _ in 0..3 {
        assert_eq!(
            w.payment().handle(ID, NOW).await.unwrap(),
            Outcome::Provisioned
        );
    }
    assert_eq!(w.invites().len(), 1);
    assert_eq!(w.mails().len(), 1);
    assert_eq!(w.api.calls.borrow().len(), 1);
}

#[tokio::test]
async fn a_delivery_that_finds_the_record_taken_by_another_delivery_carries_on_from_it() {
    let w = World::new();
    // Another delivery claimed the record and has not yet made the invite.
    w.store.insert(Subscription::new(
        ID,
        "ana",
        "ana@example.com",
        Plan::Gb500,
        Period::Monthly,
    ));
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites().len(), 1);
    assert_eq!(w.mails().len(), 1);
}

#[tokio::test]
async fn a_mail_that_fails_is_tried_again_without_another_invite() {
    let w = World::new();
    *w.mailer.down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    let pickup = w.pickups.pickups.borrow()[ID].clone();
    assert_eq!(pickup.mailed_at, None, "the code is kept, not yet sent");

    *w.mailer.down.borrow_mut() = false;
    assert_eq!(
        w.payment().handle(ID, NOW + 60).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites().len(), 1);
    assert_eq!(w.mails().len(), 1);
    assert_eq!(w.pickups.pickups.borrow()[ID].mailed_at, Some(NOW + 60));
}

#[tokio::test]
async fn a_server_that_is_down_makes_no_invite_and_the_next_delivery_does() {
    let w = World::new();
    *w.api.invite_down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    assert!(w.pickups.pickups.borrow().is_empty());
    assert!(w.mails().is_empty());

    *w.api.invite_down.borrow_mut() = false;
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites().len(), 1);
}

/// The one case this does not recover: the invite was made and its code could not be kept.
/// The server holds the pending invite, so the retry is told the name is taken, and the
/// customer is refunded rather than left with a code nobody has. The invite ends in 7 days.
#[tokio::test]
async fn an_invite_whose_code_could_not_be_kept_is_treated_as_a_taken_name() {
    let w = World::new();
    *w.pickups.down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    *w.pickups.down.borrow_mut() = false;
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::UsernameTaken
    );
    assert!(w.mails().is_empty());
}

#[tokio::test]
async fn a_name_that_has_an_account_is_taken_and_nothing_is_kept() {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::UsernameTaken
    );
    assert!(w.store.records.borrow().is_empty(), "the claim is released");
    assert!(w.pickups.pickups.borrow().is_empty());
    assert!(w.mails().is_empty());
    assert!(
        w.api.calls.borrow().iter().all(|c| c.starts_with("invite")),
        "no quota was set"
    );
}

#[tokio::test]
async fn a_name_held_by_another_subscription_is_taken_before_any_invite() {
    let w = World::new();
    w.store.insert(Subscription::new(
        "sub_other",
        "ana",
        "other@example.com",
        Plan::Gb100,
        Period::Monthly,
    ));
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::UsernameTaken
    );
    assert!(w.api.calls.borrow().is_empty());
    assert!(w.store.get(ID).await.unwrap().is_none());
}

#[tokio::test]
async fn a_name_whose_account_was_deleted_can_be_bought_again() {
    let w = World::new();
    let mut old = Subscription::new(
        "sub_old",
        "ana",
        "old@example.com",
        Plan::Gb100,
        Period::Monthly,
    );
    old.deleted_at = Some(NOW - 10);
    w.store.insert(old);
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites().len(), 1);
}

#[tokio::test]
async fn a_subscription_not_paid_for_makes_nothing() {
    for status in [
        Status::Retrying,
        Status::Cancelled {
            effective_at: NOW - 1,
        },
    ] {
        let w = World::new();
        w.subscribe(ID, "ana", Plan::Gb500, Period::Monthly, status);
        assert_eq!(w.payment().handle(ID, NOW).await.unwrap(), Outcome::NotPaid);
        assert!(w.store.records.borrow().is_empty());
        assert!(w.api.calls.borrow().is_empty());
        assert!(w.mails().is_empty());
    }
}

#[tokio::test]
async fn a_subscription_cancelled_with_its_term_still_ahead_is_paid_for() {
    let w = World::new();
    w.subscribe(
        ID,
        "ana",
        Plan::Gb500,
        Period::Yearly,
        Status::Cancelled {
            effective_at: NOW + 300 * 86_400,
        },
    );
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
}

#[tokio::test]
async fn a_checkout_without_a_usable_username_is_an_error_and_keeps_nothing() {
    for username in [None, Some(""), Some("Ana"), Some("a/b"), Some("an a")] {
        let w = World::new();
        w.provider.set_checkout(
            ID,
            Checkout {
                email: "ana@example.com".into(),
                username: username.map(str::to_owned),
                return_token: None,
            },
        );
        assert!(w.payment().handle(ID, NOW).await.is_err(), "{username:?}");
        assert!(w.store.records.borrow().is_empty());
        assert!(w.api.calls.borrow().is_empty());
    }
}

#[tokio::test]
async fn a_returning_customers_payment_is_not_made_into_a_second_account() {
    let w = World::new();
    w.provider.set_checkout(
        ID,
        Checkout {
            email: "ana@example.com".into(),
            username: Some("ana".into()),
            return_token: Some("TOKEN".into()),
        },
    );
    assert!(w.payment().handle(ID, NOW).await.is_err());
    assert!(w.store.records.borrow().is_empty());
    assert!(w.api.calls.borrow().is_empty());
}

#[tokio::test]
async fn a_provider_that_is_down_makes_nothing() {
    let w = World::new();
    *w.provider.down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    assert!(w.store.records.borrow().is_empty());
    assert!(w.api.calls.borrow().is_empty());
}

#[tokio::test]
async fn two_customers_get_two_invites() {
    let w = World::new();
    w.subscribe("sub_2", "bob", Plan::Gb100, Period::Monthly, Status::Active);
    w.payment().handle(ID, NOW).await.unwrap();
    w.payment().handle("sub_2", NOW).await.unwrap();
    assert_eq!(
        w.invites(),
        [
            ("ana".to_owned(), Some(500_000_000_000)),
            ("bob".to_owned(), Some(100_000_000_000))
        ]
    );
    assert_eq!(w.mails().len(), 2);
}
