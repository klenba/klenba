use super::*;
use crate::plan::{Period, Plan};
use crate::record::{NameRequest, Pickup, Subscription};
use crate::testing::{FakeApi, FakeTransactions, MemNames, MemPickups, MemStore};

const NOW: i64 = 1_800_000_000;
const TXN: &str = "txn_1";
const SUB: &str = "sub_1";

#[tokio::test]
async fn a_name_is_free_unless_someone_has_it() {
    let store = MemStore::default();
    let api = FakeApi::default();
    api.add_user("ana", 0, None);
    store.insert(Subscription::new(
        "sub_9",
        "bob",
        "bob@example.com",
        Plan::Gb100,
        Period::Monthly,
    ));

    let check = |name: &'static str| {
        let (store, api) = (&store, &api);
        async move { availability(store, api, name).await.unwrap() }
    };
    assert_eq!(check("carol").await, Availability::Free);
    assert_eq!(check("ana").await, Availability::Taken, "an account");
    assert_eq!(check("bob").await, Availability::Taken, "a paying customer");
    assert_eq!(check("Not A Name").await, Availability::Invalid);
    assert_eq!(check("").await, Availability::Invalid);
}

/// The users list does not show a name that an invite nobody has used holds, and the server
/// refuses an invite for it, so the page must not tell the customer it is free.
#[tokio::test]
async fn a_name_held_by_an_unused_invite_is_taken() {
    let store = MemStore::default();
    let api = FakeApi::default();
    api.invite("dora", None).await.unwrap();
    assert!(!api.has_user("dora"), "no account yet");
    assert_eq!(
        availability(&store, &api, "dora").await.unwrap(),
        Availability::Taken
    );
}

#[tokio::test]
async fn a_deleted_accounts_name_is_free_again() {
    let store = MemStore::default();
    let mut record = Subscription::new(
        "sub_9",
        "bob",
        "bob@example.com",
        Plan::Gb100,
        Period::Monthly,
    );
    record.deleted_at = Some(NOW);
    store.insert(record);
    let api = FakeApi::default();
    assert_eq!(
        availability(&store, &api, "bob").await.unwrap(),
        Availability::Free
    );
}

#[tokio::test]
async fn a_server_that_cannot_be_asked_is_an_error_not_a_free_name() {
    let store = MemStore::default();
    let api = FakeApi::default();
    *api.users_down.borrow_mut() = true;
    assert!(availability(&store, &api, "carol").await.is_err());
}

struct World {
    transactions: FakeTransactions,
    pickups: MemPickups,
    names: MemNames,
    store: MemStore,
}

impl World {
    fn new() -> World {
        World {
            transactions: FakeTransactions::default(),
            pickups: MemPickups::default(),
            names: MemNames::default(),
            store: MemStore::default(),
        }
    }

    fn paid(&self, subscription: Option<&str>) {
        self.transactions
            .started
            .borrow_mut()
            .insert(TXN.to_owned(), subscription.map(str::to_owned));
    }

    fn invite(&self, expires_at: i64) {
        self.pickups.pickups.borrow_mut().insert(
            SUB.to_owned(),
            Pickup {
                subscription_id: SUB.to_owned(),
                username: "ana".into(),
                code: "0123456789abcdef0123456789abcdef".into(),
                expires_at,
                mailed_at: None,
            },
        );
    }

    async fn landing(&self, now: i64) -> Landing {
        Return {
            transactions: &self.transactions,
            pickups: &self.pickups,
            names: &self.names,
            store: &self.store,
        }
        .landing(TXN, now)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn before_the_providers_events_arrive_the_page_waits() {
    let w = World::new();
    w.paid(None);
    assert_eq!(
        w.landing(NOW).await,
        Landing::Pending,
        "no subscription yet"
    );
    w.paid(Some(SUB));
    assert_eq!(w.landing(NOW).await, Landing::Pending, "no invite yet");
}

#[tokio::test]
async fn the_code_is_shown_once() {
    let w = World::new();
    w.paid(Some(SUB));
    w.invite(NOW + 1_000);
    assert_eq!(
        w.landing(NOW).await,
        Landing::Code {
            code: "0123456789abcdef0123456789abcdef".into(),
            expires_at: NOW + 1_000
        }
    );
    assert_eq!(w.landing(NOW + 1).await, Landing::AlreadyShown);
    assert_eq!(w.landing(NOW + 2).await, Landing::AlreadyShown);
}

#[tokio::test]
async fn an_invite_that_ended_is_not_shown() {
    let w = World::new();
    w.paid(Some(SUB));
    w.invite(NOW);
    assert_eq!(w.landing(NOW).await, Landing::Expired);
    assert!(
        w.pickups.shown.borrow().is_empty(),
        "and it is not marked shown"
    );
}

#[tokio::test]
async fn a_name_taken_after_payment_says_so_and_then_shows_the_code_of_the_name_chosen() {
    let w = World::new();
    w.paid(Some(SUB));
    w.names.requests.borrow_mut().insert(
        SUB.to_owned(),
        NameRequest {
            subscription_id: SUB.to_owned(),
            email: "ana@example.com".into(),
            token: "T".repeat(26),
            created_at: NOW,
            mailed_at: None,
        },
    );
    let taken = Landing::NameTaken {
        token: "T".repeat(26),
    };
    assert_eq!(w.landing(NOW).await, taken);
    assert_eq!(w.landing(NOW + 1).await, taken, "as often as asked");

    w.invite(NOW + 1_000);
    assert!(matches!(w.landing(NOW + 2).await, Landing::Code { .. }));
}

#[tokio::test]
async fn a_provider_that_cannot_be_asked_is_an_error() {
    let w = World::new();
    w.paid(Some(SUB));
    *w.transactions.down.borrow_mut() = true;
    let answer = Return {
        transactions: &w.transactions,
        pickups: &w.pickups,
        names: &w.names,
        store: &w.store,
    }
    .landing(TXN, NOW)
    .await;
    assert!(answer.is_err());
}

#[tokio::test]
async fn a_payment_that_returned_to_a_lapsed_account_says_so() {
    let w = World::new();
    w.paid(Some(SUB));
    assert_eq!(w.landing(NOW).await, Landing::Pending, "nothing yet");
    let mut record = Subscription::new(SUB, "ana", "ana@example.com", Plan::Gb100, Period::Monthly);
    w.store.insert(record.clone());
    assert_eq!(
        w.landing(NOW).await,
        Landing::Pending,
        "an ordinary record is not a return"
    );
    record.attached_at = Some(NOW);
    w.store.insert(record);
    assert_eq!(w.landing(NOW + 1).await, Landing::Returned);
    assert_eq!(w.landing(NOW + 2).await, Landing::Returned, "every time");
}

#[tokio::test]
async fn the_holder_of_a_token_is_told_what_the_holder_of_the_payment_is() {
    let w = World::new();
    let token = "T".repeat(26);
    w.names.requests.borrow_mut().insert(
        SUB.to_owned(),
        NameRequest {
            subscription_id: SUB.to_owned(),
            email: "ana@example.com".into(),
            token: token.clone(),
            created_at: NOW,
            mailed_at: None,
        },
    );
    let by_token = |now: i64| {
        let (w, token) = (&w, token.clone());
        async move {
            Return {
                transactions: &w.transactions,
                pickups: &w.pickups,
                names: &w.names,
                store: &w.store,
            }
            .landing_for_token(&token, now)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        by_token(NOW).await,
        Landing::NameTaken {
            token: token.clone()
        }
    );

    w.invite(NOW + 1_000);
    assert!(matches!(by_token(NOW + 1).await, Landing::Code { .. }));
    assert_eq!(by_token(NOW + 2).await, Landing::AlreadyShown, "once");

    let strangers = Return {
        transactions: &w.transactions,
        pickups: &w.pickups,
        names: &w.names,
        store: &w.store,
    }
    .landing_for_token("NOBODYS", NOW)
    .await
    .unwrap();
    assert_eq!(strangers, Landing::Pending, "no token, nothing said");
}
