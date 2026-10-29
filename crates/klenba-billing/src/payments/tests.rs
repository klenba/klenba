use super::*;
use crate::plan::{Period, Plan};
use crate::testing::{
    FakeApi, FakeMailer, FakeProvider, FakeRandom, MemCodes, MemNames, MemPickups, MemStore,
};
use crate::traits::{Checkout, ProviderSub};

const NOW: i64 = 1_800_000_000;
const ID: &str = "sub_1";
const EXPIRES: i64 = NOW + 7 * 86_400;

struct World {
    provider: FakeProvider,
    api: FakeApi,
    store: MemStore,
    pickups: MemPickups,
    names: MemNames,
    codes: MemCodes,
    random: FakeRandom,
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
            names: MemNames::default(),
            codes: MemCodes::default(),
            random: FakeRandom::default(),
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

    fn payment(
        &self,
    ) -> FirstPayment<
        '_,
        FakeProvider,
        FakeApi,
        MemStore,
        MemPickups,
        MemNames,
        FakeMailer,
        FakeRandom,
        MemCodes,
    > {
        FirstPayment {
            provider: &self.provider,
            api: &self.api,
            store: &self.store,
            pickups: &self.pickups,
            names: &self.names,
            mailer: &self.mailer,
            random: &self.random,
            codes: &self.codes,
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

/// An invite was made and its code could not be kept: the server holds the pending invite,
/// so the retry is told the name is taken. The customer is not refunded and not left with a
/// code nobody has: they are asked for another name, and the orphan invite ends in 7 days.
#[tokio::test]
async fn an_invite_whose_code_could_not_be_kept_ends_in_a_request_for_another_name() {
    let w = World::new();
    *w.pickups.down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    *w.pickups.down.borrow_mut() = false;
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::NameTaken
    );
    assert_eq!(w.mails().len(), 1);
    assert!(w.mails()[0].starts_with("name ana@example.com "));
}

#[tokio::test]
async fn a_name_that_has_an_account_keeps_the_payment_and_asks_for_another_name() {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::NameTaken
    );
    assert!(w.store.records.borrow().is_empty(), "the claim is released");
    assert!(w.pickups.pickups.borrow().is_empty());
    assert!(
        w.api.calls.borrow().iter().all(|c| c.starts_with("invite")),
        "no quota was set"
    );

    let request = w.names.requests.borrow()[ID].clone();
    assert_eq!(request.email, "ana@example.com");
    assert_eq!(request.token.len(), 26);
    assert_eq!(request.mailed_at, Some(NOW));
    assert_eq!(
        w.mails(),
        [format!("name ana@example.com {}", request.token)]
    );
}

#[tokio::test]
async fn a_name_held_by_another_subscription_asks_for_another_name_before_any_invite() {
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
        Outcome::NameTaken
    );
    assert!(w.api.calls.borrow().is_empty());
    assert!(w.store.get(ID).await.unwrap().is_none());
    assert!(w.names.requests.borrow().contains_key(ID));
}

#[tokio::test]
async fn the_same_taken_event_again_makes_one_request_and_one_mail() {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    for _ in 0..3 {
        assert_eq!(
            w.payment().handle(ID, NOW).await.unwrap(),
            Outcome::NameTaken
        );
    }
    assert_eq!(w.names.requests.borrow().len(), 1);
    assert_eq!(w.mails().len(), 1);
    assert_eq!(w.invites().len(), 0);
}

#[tokio::test]
async fn a_link_that_could_not_be_mailed_is_mailed_by_the_next_delivery() {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    *w.mailer.down.borrow_mut() = true;
    assert!(w.payment().handle(ID, NOW).await.is_err());
    assert_eq!(w.names.requests.borrow()[ID].mailed_at, None);

    *w.mailer.down.borrow_mut() = false;
    assert_eq!(
        w.payment().handle(ID, NOW + 60).await.unwrap(),
        Outcome::NameTaken
    );
    assert_eq!(w.mails().len(), 1);
    assert_eq!(w.names.requests.borrow()[ID].mailed_at, Some(NOW + 60));
}

/// The token of the request the taken name made.
async fn taken_world() -> (World, String) {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    w.payment().handle(ID, NOW).await.unwrap();
    let token = w.names.requests.borrow()[ID].token.clone();
    (w, token)
}

#[tokio::test]
async fn another_name_chosen_with_the_token_makes_the_invite_for_it() {
    let (w, token) = taken_world().await;
    assert_eq!(
        w.payment().choose(&token, "ana2", NOW + 60).await.unwrap(),
        Chosen::Provisioned
    );
    assert_eq!(w.invites(), [("ana2".to_owned(), Some(500_000_000_000))]);
    let record = w.store.record(ID);
    assert_eq!(
        (record.username.as_str(), record.email.as_str(), record.plan),
        ("ana2", "ana@example.com", Plan::Gb500)
    );
    let invite_mail = format!("invite ana@example.com {:032x} {EXPIRES}", 1);
    assert_eq!(w.mails().last().unwrap(), &invite_mail);
    assert_eq!(w.mails().len(), 2, "the link, then the invite");
}

#[tokio::test]
async fn a_choice_submitted_twice_makes_one_invite() {
    let (w, token) = taken_world().await;
    for _ in 0..3 {
        assert_eq!(
            w.payment().choose(&token, "ana2", NOW + 60).await.unwrap(),
            Chosen::Provisioned
        );
    }
    assert_eq!(w.invites().len(), 1);
    assert_eq!(w.mails().len(), 2);
}

#[tokio::test]
async fn once_a_name_is_chosen_another_is_refused() {
    let (w, token) = taken_world().await;
    w.payment().choose(&token, "ana2", NOW).await.unwrap();
    assert_eq!(
        w.payment().choose(&token, "ana3", NOW).await.unwrap(),
        Chosen::AlreadyChosen
    );
    assert_eq!(w.invites().len(), 1);
}

#[tokio::test]
async fn a_name_that_is_taken_too_may_be_tried_again() {
    let (w, token) = taken_world().await;
    w.api.add_user("ana2", 0, None);
    assert_eq!(
        w.payment().choose(&token, "ana2", NOW).await.unwrap(),
        Chosen::Taken
    );
    assert!(w.store.get(ID).await.unwrap().is_none(), "nothing is kept");
    assert_eq!(w.invites().len(), 0);

    assert_eq!(
        w.payment().choose(&token, "ana3", NOW).await.unwrap(),
        Chosen::Provisioned
    );
    assert_eq!(w.invites(), [("ana3".to_owned(), Some(500_000_000_000))]);
}

#[tokio::test]
async fn a_name_held_by_another_subscription_is_taken_too() {
    let (w, token) = taken_world().await;
    w.store.insert(Subscription::new(
        "sub_other",
        "ana2",
        "other@example.com",
        Plan::Gb100,
        Period::Monthly,
    ));
    assert_eq!(
        w.payment().choose(&token, "ana2", NOW).await.unwrap(),
        Chosen::Taken
    );
}

#[tokio::test]
async fn only_the_token_of_the_payment_chooses() {
    let (w, token) = taken_world().await;
    for wrong in ["", "WRONG", &token.to_lowercase(), &token[1..]] {
        assert_eq!(
            w.payment().choose(wrong, "ana2", NOW).await.unwrap(),
            Chosen::NoSuchToken,
            "{wrong:?}"
        );
    }
    assert!(w.store.records.borrow().is_empty());
    assert_eq!(w.invites().len(), 0);
}

#[tokio::test]
async fn a_name_the_server_could_not_have_is_invalid_and_changes_nothing() {
    let (w, token) = taken_world().await;
    for bad in ["", "Ana", "a/b", "an a", "../x"] {
        assert_eq!(
            w.payment().choose(&token, bad, NOW).await.unwrap(),
            Chosen::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(w.invites().len(), 0);
}

#[tokio::test]
async fn a_payment_no_longer_paid_for_does_not_choose() {
    let (w, token) = taken_world().await;
    w.subscribe(
        ID,
        "ana",
        Plan::Gb500,
        Period::Monthly,
        Status::Cancelled {
            effective_at: NOW - 1,
        },
    );
    assert_eq!(
        w.payment().choose(&token, "ana2", NOW).await.unwrap(),
        Chosen::NotPaid
    );
    assert_eq!(w.invites().len(), 0);
}

#[tokio::test]
async fn the_event_again_after_a_name_is_chosen_finds_the_account_and_does_nothing_new() {
    let (w, token) = taken_world().await;
    w.payment().choose(&token, "ana2", NOW).await.unwrap();
    assert_eq!(
        w.payment().handle(ID, NOW + 120).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites().len(), 1);
    assert_eq!(w.mails().len(), 2);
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

/// No code was verified for the name, so the token proves nothing: the payment is an ordinary
/// one, and a free name becomes an account with an invite like any other.
#[tokio::test]
async fn a_return_token_with_no_verified_code_behind_it_is_an_ordinary_payment() {
    let w = World::new();
    w.provider.set_checkout(
        ID,
        Checkout {
            email: "ana@example.com".into(),
            username: Some("ana".into()),
            return_token: Some("TOKEN".into()),
        },
    );
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites(), [("ana".to_owned(), Some(500_000_000_000))]);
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

/// The server, as the first event waits on it for an invite: the invite is made, and a
/// second event for the same payment runs to its end before the first hears the answer, as
/// two events that arrive in the same second do.
struct AnotherEventWhileInviting<'a> {
    world: &'a World,
    answered: std::cell::Cell<bool>,
    second: std::cell::RefCell<Option<Result<Outcome>>>,
}

impl ProvisioningApi for AnotherEventWhileInviting<'_> {
    async fn invite(&self, username: &str, quota_bytes: Option<u64>) -> Result<Invited> {
        let made = self.world.api.invite(username, quota_bytes).await?;
        if !self.answered.replace(true) {
            *self.second.borrow_mut() = Some(self.world.payment().handle(ID, NOW).await);
        }
        Ok(made)
    }

    async fn users(&self) -> Result<Vec<klenba_protocol::AdminUser>> {
        self.world.api.users().await
    }

    async fn reserved(&self, username: &str) -> Result<bool> {
        self.world.api.reserved(username).await
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) -> Result<bool> {
        self.world.api.set_quota(username, quota_bytes).await
    }
}

#[tokio::test]
async fn an_event_that_arrives_while_another_makes_the_invite_leaves_the_name_alone() {
    let w = World::new();
    let api = AnotherEventWhileInviting {
        world: &w,
        answered: std::cell::Cell::new(false),
        second: std::cell::RefCell::new(None),
    };
    let first = FirstPayment {
        provider: &w.provider,
        api: &api,
        store: &w.store,
        pickups: &w.pickups,
        names: &w.names,
        mailer: &w.mailer,
        random: &w.random,
        codes: &w.codes,
    };
    assert_eq!(first.handle(ID, NOW).await.unwrap(), Outcome::Provisioned);

    // The second event could not tell the invite was being made, and said so, so that the
    // provider sends it again; it did not take the invite's own name for a stranger's.
    assert!(api.second.borrow().as_ref().unwrap().is_err());
    assert!(w.store.get(ID).await.unwrap().is_some(), "the name is kept");
    assert!(
        w.names.get(ID).await.unwrap().is_none(),
        "no request for another name"
    );
    assert_eq!(
        w.api
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("invite"))
            .count(),
        1,
        "one invite"
    );
    assert_eq!(w.mailer.sent.borrow().len(), 1, "one mail, with the code");
    assert!(w.mailer.sent.borrow()[0].starts_with("invite ana@example.com"));

    // Sent again, it finds the work done.
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.mailer.sent.borrow().len(), 1);
    assert_eq!(
        w.api
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("invite"))
            .count(),
        1
    );
}

/// The mailer, as the first event waits on it: a second event for the same payment runs to
/// its end before the mail goes, as the events of one purchase do when they arrive together.
struct AnotherEventWhileMailing<'a> {
    world: &'a World,
    answered: std::cell::Cell<bool>,
    second: std::cell::RefCell<Option<Result<Outcome>>>,
}

impl AnotherEventWhileMailing<'_> {
    async fn meanwhile(&self) {
        if !self.answered.replace(true) {
            *self.second.borrow_mut() = Some(self.world.payment().handle(ID, NOW).await);
        }
    }
}

impl Mailer for AnotherEventWhileMailing<'_> {
    async fn lapse_began(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.world.mailer.lapse_began(to, deletes_on).await
    }

    async fn final_warning(&self, to: &Subscription, deletes_on: i64) -> Result<()> {
        self.world.mailer.final_warning(to, deletes_on).await
    }

    async fn return_code(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        self.world.mailer.return_code(to, code, expires_at).await
    }

    async fn invite(&self, to: &Subscription, code: &str, expires_at: i64) -> Result<()> {
        self.meanwhile().await;
        self.world.mailer.invite(to, code, expires_at).await
    }

    async fn name_taken(&self, to: &str, token: &str) -> Result<()> {
        self.meanwhile().await;
        self.world.mailer.name_taken(to, token).await
    }
}

fn payment_through<'a>(
    w: &'a World,
    mailer: &'a AnotherEventWhileMailing<'a>,
) -> FirstPayment<
    'a,
    FakeProvider,
    FakeApi,
    MemStore,
    MemPickups,
    MemNames,
    AnotherEventWhileMailing<'a>,
    FakeRandom,
    MemCodes,
> {
    FirstPayment {
        provider: &w.provider,
        api: &w.api,
        store: &w.store,
        pickups: &w.pickups,
        names: &w.names,
        mailer,
        random: &w.random,
        codes: &w.codes,
    }
}

fn while_mailing(w: &World) -> AnotherEventWhileMailing<'_> {
    AnotherEventWhileMailing {
        world: w,
        answered: std::cell::Cell::new(false),
        second: std::cell::RefCell::new(None),
    }
}

#[tokio::test]
async fn events_that_arrive_while_the_invite_is_mailed_do_not_mail_it_again() {
    let w = World::new();
    let mailer = while_mailing(&w);
    assert_eq!(
        payment_through(&w, &mailer).handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    // The second could not tell the mail was on its way, and said so, so that it is sent
    // again; it did not send the mail itself.
    assert!(mailer.second.borrow().as_ref().unwrap().is_err());
    assert_eq!(w.mails().len(), 1, "one mail, not one per event");

    assert_eq!(
        w.payment().handle(ID, NOW + 30).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.mails().len(), 1);
}

#[tokio::test]
async fn events_that_arrive_while_the_name_link_is_mailed_do_not_mail_it_again() {
    let w = World::new();
    w.api.add_user("ana", 0, None);
    let mailer = while_mailing(&w);
    assert_eq!(
        payment_through(&w, &mailer).handle(ID, NOW).await.unwrap(),
        Outcome::NameTaken
    );
    assert!(mailer.second.borrow().as_ref().unwrap().is_err());
    assert_eq!(w.mails().len(), 1, "one link, not one per event");

    assert_eq!(
        w.payment().handle(ID, NOW + 30).await.unwrap(),
        Outcome::NameTaken
    );
    assert_eq!(w.mails().len(), 1);
}

#[tokio::test]
async fn an_invite_mail_whose_sender_was_cut_off_is_sent_again_after_a_wait_not_before() {
    let w = World::new();
    w.payment().handle(ID, NOW).await.unwrap();
    assert_eq!(w.mails().len(), 1);
    // As if the Worker was cut off after the mail went and before it was noted as sent.
    w.pickups
        .pickups
        .borrow_mut()
        .get_mut(ID)
        .unwrap()
        .mailed_at = None;
    w.pickups.mailing.borrow_mut().insert(ID.to_owned(), NOW);

    assert!(w.payment().handle(ID, NOW + 60).await.is_err());
    assert_eq!(
        w.mails().len(),
        1,
        "the other delivery may still be sending"
    );

    assert_eq!(
        w.payment().handle(ID, NOW + 6 * 60).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.mails().len(), 2, "it did not go, as far as anyone knows");
    assert_eq!(
        w.payment().handle(ID, NOW + 7 * 60).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.mails().len(), 2);
}

// ---- A returning customer (D14) ----------------------------------------------------------

const OLD: &str = "sub_old";
const TOKEN: &str = "TOKEN0TOKEN0TOKEN0TOKEN0TO";
const DAY: i64 = 86_400;

impl World {
    /// `ana` lapsed 20 days ago on `sub_old` and has an account with no quota left; the
    /// customer verified a code for it, and now pays for `ID` with the token.
    fn lapsed_account_and_a_return(&self) {
        let mut old =
            Subscription::new(OLD, "ana", "old@example.com", Plan::Gb100, Period::Monthly);
        old.lapsed_at = Some(NOW - 20 * DAY);
        old.lapse_warned_at = Some(NOW - 20 * DAY);
        self.store.insert(old);
        self.api.add_user("ana", 7, Some(0));
        self.codes
            .codes
            .borrow_mut()
            .insert("ana".to_owned(), verified_code(TOKEN));
        self.provider.set_checkout(
            ID,
            Checkout {
                email: "new@example.com".to_owned(),
                username: Some("ana".to_owned()),
                return_token: Some(TOKEN.to_owned()),
            },
        );
    }
}

fn verified_code(token: &str) -> crate::record::ReturnCode {
    crate::record::ReturnCode {
        username: "ana".to_owned(),
        email: "old@example.com".to_owned(),
        code: "ABCDEFGH".to_owned(),
        issued_at: NOW - 60,
        tries: 1,
        token: Some(token.to_owned()),
        verified_at: Some(NOW - 30),
    }
}

#[tokio::test]
async fn a_returning_customers_payment_takes_over_the_lapsed_account_and_makes_no_invite() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Returned
    );

    let kept = w.store.record(ID);
    assert_eq!(kept.username, "ana");
    assert_eq!(
        kept.email, "new@example.com",
        "the new address replaces the old"
    );
    assert_eq!(kept.plan, Plan::Gb500);
    assert_eq!(kept.lapsed_at, None, "the lapse is cleared");
    assert_eq!(kept.lapse_warned_at, None);
    assert!(kept.attached_at.is_some());
    assert!(
        w.store.get(OLD).await.unwrap().is_none(),
        "the account has one record"
    );
    assert_eq!(
        w.api.quota_of("ana"),
        Some(500_000_000_000),
        "the new plan's"
    );
    assert!(w.invites().is_empty(), "the account exists: no invite");
    assert!(w.mails().is_empty(), "and nothing to mail");
    assert!(
        w.codes.get("ana").await.unwrap().is_none(),
        "the token is used up"
    );
}

#[tokio::test]
async fn an_attach_that_stopped_half_way_is_finished_without_asking_for_an_invite() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    // What the first delivery left if it died after the record changed hands and before the
    // quota was set: the record has the new subscription, the account still has no quota.
    let new = Subscription::new(ID, "ana", "new@example.com", Plan::Gb500, Period::Monthly);
    assert!(w.store.attach(OLD, &new, NOW).await.unwrap());
    assert_eq!(w.api.quota_of("ana"), Some(0));

    assert_eq!(
        w.payment().handle(ID, NOW + 5).await.unwrap(),
        Outcome::Returned
    );
    assert_eq!(w.api.quota_of("ana"), Some(500_000_000_000));
    // Without the marker the retry asked for an invite, was told the name had an account, and
    // mailed the customer a link to choose another name for their own account.
    assert!(
        w.api
            .calls
            .borrow()
            .iter()
            .all(|c| !c.starts_with("invite"))
    );
    assert!(w.names.get(ID).await.unwrap().is_none());
    assert!(w.mails().is_empty());

    // And again, after the token is gone.
    assert_eq!(
        w.payment().handle(ID, NOW + 10).await.unwrap(),
        Outcome::Returned
    );
}

#[tokio::test]
async fn a_token_that_does_not_hold_leaves_the_lapsed_account_alone() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    w.provider.set_checkout(
        ID,
        Checkout {
            email: "new@example.com".to_owned(),
            username: Some("ana".to_owned()),
            return_token: Some("NOT-THE-TOKEN".to_owned()),
        },
    );
    // An ordinary first payment for a name that has an account: the customer is sent the
    // link to choose another, and the account is as it was.
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::NameTaken
    );
    assert!(w.store.get(OLD).await.unwrap().is_some());
    assert_eq!(w.api.quota_of("ana"), Some(0));
    assert!(w.invites().is_empty());
}

#[tokio::test]
async fn a_token_expired_after_a_day_does_not_hold() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    assert_eq!(
        w.payment()
            .handle(ID, NOW + crate::returning::TOKEN_TTL + 1_000)
            .await
            .unwrap(),
        Outcome::NameTaken
    );
    assert_eq!(w.api.quota_of("ana"), Some(0));
}

#[tokio::test]
async fn an_account_that_is_not_lapsed_is_not_attached_to() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    let mut active = w.store.record(OLD);
    active.lapsed_at = None;
    w.store.insert(active);
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::NameTaken
    );
    assert!(w.store.get(OLD).await.unwrap().is_some());
}

#[tokio::test]
async fn an_account_deleted_before_the_payment_is_an_ordinary_new_account() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    let mut gone = w.store.record(OLD);
    gone.deleted_at = Some(NOW - DAY);
    w.store.insert(gone);
    w.api.users.borrow_mut().clear();
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites(), [("ana".to_owned(), Some(500_000_000_000))]);
}

#[tokio::test]
async fn a_returning_payment_for_an_account_that_was_never_made_makes_it() {
    let w = World::new();
    w.lapsed_account_and_a_return();
    // The first invite was never used, so the server has no such user.
    w.api.users.borrow_mut().clear();
    assert_eq!(
        w.payment().handle(ID, NOW).await.unwrap(),
        Outcome::Provisioned
    );
    assert_eq!(w.invites(), [("ana".to_owned(), Some(500_000_000_000))]);
}
