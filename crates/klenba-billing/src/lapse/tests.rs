use klenba_protocol::AdminUser;

use super::*;
use crate::plan::{Period, Plan};
use crate::testing::{FakeApi, FakeMailer, FakeProvider, MemStore};
use crate::traits::Status;

const GB: u64 = 1_000_000_000;
const NOW: i64 = 1_800_000_000;
const ID: &str = "sub_1";

struct World {
    provider: FakeProvider,
    api: FakeApi,
    mailer: FakeMailer,
    store: MemStore,
}

impl World {
    /// `ana`, on the 500 GB plan with a 500 GB quota, using 80 GB.
    fn new() -> World {
        let w = World {
            provider: FakeProvider::default(),
            api: FakeApi::default(),
            mailer: FakeMailer::default(),
            store: MemStore::default(),
        };
        w.api
            .add_user("ana", 80 * GB, Some(Plan::Gb500.quota_bytes()));
        w.store.insert(Subscription::new(
            ID,
            "ana",
            "ana@example.com",
            Plan::Gb500,
            Period::Monthly,
        ));
        w.provider(Plan::Gb500, Status::Active);
        w
    }

    fn provider(&self, plan: Plan, status: Status) {
        self.provider.set(
            ID,
            ProviderSub {
                plan,
                period: Period::Monthly,
                status,
            },
        );
    }

    fn lapse(&self) -> Lapse<'_, FakeProvider, FakeApi, FakeMailer, MemStore> {
        Lapse {
            provider: &self.provider,
            api: &self.api,
            mailer: &self.mailer,
            store: &self.store,
        }
    }

    fn quota_calls(&self) -> usize {
        self.api
            .calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("quota"))
            .count()
    }
}

#[tokio::test]
async fn a_cancelled_subscription_makes_the_account_read_only_and_says_when_it_ends() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(0), "read-only: a quota of zero");
    let record = w.store.record(ID);
    assert_eq!(record.lapsed_at, Some(NOW));
    assert_eq!(record.last_usage_bytes, 80 * GB);
    assert_eq!(
        *w.mailer.sent.borrow(),
        [format!("lapse ana@example.com {}", NOW + 60 * DAY)]
    );
}

#[tokio::test]
async fn a_charge_still_being_retried_changes_nothing() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Retrying);
    w.lapse().reconcile(ID, NOW).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
    assert_eq!(w.store.record(ID).lapsed_at, None);
    assert!(w.mailer.sent.borrow().is_empty());
    assert_eq!(w.quota_calls(), 0);
}

#[tokio::test]
async fn paying_again_on_day_20_restores_the_plan_and_clears_the_lapse() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(0));

    w.provider(Plan::Gb500, Status::Active);
    w.lapse().reconcile(ID, NOW + 20 * DAY).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
    let record = w.store.record(ID);
    assert_eq!(record.lapsed_at, None);
    assert_eq!(record.lapse_warned_at, None);
    assert_eq!(record.final_warned_at, None);
}

#[tokio::test]
async fn an_upgrade_sets_the_new_quota() {
    let w = World::new();
    w.api.users.borrow_mut()[0].quota_bytes = Some(Plan::Gb100.quota_bytes());
    w.store.insert(Subscription::new(
        ID,
        "ana",
        "ana@example.com",
        Plan::Gb100,
        Period::Monthly,
    ));
    w.provider(Plan::Gb500, Status::Active);
    w.lapse().reconcile(ID, NOW).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
    assert_eq!(w.store.record(ID).plan, Plan::Gb500);
}

#[tokio::test]
async fn a_downgrade_below_usage_sets_the_quota_and_deletes_nothing() {
    let w = World::new();
    w.api.users.borrow_mut()[0].usage_bytes = 300 * GB;
    w.provider(Plan::Gb100, Status::Active);
    w.lapse().reconcile(ID, NOW).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(100 * GB));
    assert!(
        w.api.calls.borrow().iter().all(|c| c.starts_with("quota")),
        "only the quota is touched: {:?}",
        w.api.calls
    );
    assert_eq!(w.store.record(ID).lapsed_at, None, "not a lapse");
}

#[tokio::test]
async fn a_yearly_plan_cancelled_in_month_3_keeps_its_quota_until_the_term_ends() {
    let w = World::new();
    let term_ends = NOW + 270 * DAY;
    w.provider(
        Plan::Gb500,
        Status::Cancelled {
            effective_at: term_ends,
        },
    );
    w.lapse().reconcile(ID, NOW).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
    assert_eq!(w.store.record(ID).lapsed_at, None);
    assert!(w.mailer.sent.borrow().is_empty());

    // The term ends and the daily pass runs a day late: the lapse began when it ended.
    w.lapse().daily(term_ends + DAY).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(0));
    assert_eq!(w.store.record(ID).lapsed_at, Some(term_ends));
    assert_eq!(
        *w.mailer.sent.borrow(),
        [format!("lapse ana@example.com {}", term_ends + 60 * DAY)]
    );
}

#[tokio::test]
async fn an_event_received_twice_changes_nothing_the_second_time() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();
    let (calls, mail, record) = (
        w.api.calls.borrow().len(),
        w.mailer.sent.borrow().len(),
        w.store.record(ID),
    );
    w.lapse().reconcile(ID, NOW + 5).await.unwrap();

    assert_eq!(w.api.calls.borrow().len(), calls, "no second quota call");
    assert_eq!(w.mailer.sent.borrow().len(), mail, "one email");
    assert_eq!(w.store.record(ID), record);
}

#[tokio::test]
async fn the_provider_decides_whatever_order_the_events_came_in() {
    // The cancellation was delivered, then the payment before it: the provider's state
    // is cancelled either way, and so is the account.
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();
    w.lapse().reconcile(ID, NOW + 1).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(0));
    assert_eq!(w.store.record(ID).lapsed_at, Some(NOW));
}

#[tokio::test]
async fn deleting_files_during_a_lapse_gives_no_room_to_upload() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();

    // The customer deletes 20 GB. The quota is zero whatever their usage, so nothing
    // can be uploaded, and the pass only keeps the usage for the deletion log.
    w.api.users.borrow_mut()[0].usage_bytes = 60 * GB;
    let calls = w.api.calls.borrow().len();
    w.lapse().daily(NOW + DAY).await.unwrap();

    assert_eq!(w.api.quota_of("ana"), Some(0));
    assert_eq!(w.api.calls.borrow().len(), calls, "no quota call needed");
    assert_eq!(w.store.record(ID).last_usage_bytes, 60 * GB);
    assert_eq!(w.mailer.sent.borrow().len(), 1, "no new email each day");
}

#[tokio::test]
async fn the_daily_pass_puts_a_raised_quota_back_to_zero() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();

    w.api.users.borrow_mut()[0].quota_bytes = Some(500 * GB);
    w.lapse().daily(NOW + DAY).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(0));
}

#[tokio::test]
async fn a_quota_waits_for_the_account_to_exist() {
    let w = World::new();
    w.api.users.borrow_mut().clear();
    w.lapse().reconcile(ID, NOW).await.unwrap();
    assert_eq!(w.quota_calls(), 0, "an invite that has not been used yet");

    w.api.users.borrow_mut().push(AdminUser {
        username: "ana".into(),
        disabled: false,
        usage_bytes: 0,
        quota_bytes: None,
        devices: 1,
    });
    w.lapse().daily(NOW + DAY).await.unwrap();
    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
}

#[tokio::test]
async fn the_final_warning_goes_out_a_week_before_the_deletion_once() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();

    w.lapse().daily(NOW + 52 * DAY).await.unwrap();
    assert_eq!(w.mailer.sent.borrow().len(), 1, "too early");

    w.lapse().daily(NOW + 53 * DAY).await.unwrap();
    w.lapse().daily(NOW + 54 * DAY).await.unwrap();
    assert_eq!(
        w.mailer.sent.borrow()[1],
        format!("final ana@example.com {}", NOW + 60 * DAY)
    );
    assert_eq!(w.mailer.sent.borrow().len(), 2, "sent once");
    assert_eq!(w.store.record(ID).final_warned_at, Some(NOW + 53 * DAY));
}

#[tokio::test]
async fn a_failing_mailer_cannot_undo_the_lapse_and_the_email_is_sent_later() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    *w.mailer.down.borrow_mut() = true;
    assert!(w.lapse().reconcile(ID, NOW).await.is_err());
    assert_eq!(w.api.quota_of("ana"), Some(0));
    assert_eq!(w.store.record(ID).lapsed_at, Some(NOW));
    assert_eq!(w.store.record(ID).lapse_warned_at, None);

    *w.mailer.down.borrow_mut() = false;
    w.lapse().daily(NOW + DAY).await.unwrap();
    assert_eq!(
        *w.mailer.sent.borrow(),
        [format!("lapse ana@example.com {}", NOW + 60 * DAY)]
    );
}

#[tokio::test]
async fn a_provider_that_is_down_changes_nothing() {
    let w = World::new();
    *w.provider.down.borrow_mut() = true;
    assert!(w.lapse().reconcile(ID, NOW).await.is_err());
    assert_eq!(w.api.quota_of("ana"), Some(500 * GB));
    assert_eq!(w.store.record(ID).lapsed_at, None);
}

#[tokio::test]
async fn one_accounts_failure_does_not_stop_the_others() {
    let w = World::new();
    w.store.insert(Subscription::new(
        "sub_unknown",
        "bob",
        "bob@example.com",
        Plan::Gb100,
        Period::Monthly,
    ));
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    let failures = w.lapse().daily(NOW).await.unwrap();

    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, "sub_unknown");
    assert_eq!(w.api.quota_of("ana"), Some(0), "ana was still handled");
}

#[tokio::test]
async fn an_unknown_subscription_is_an_error() {
    let w = World::new();
    assert!(w.lapse().reconcile("sub_nope", NOW).await.is_err());
}

#[test]
fn the_deletion_date_and_the_last_warning_are_60_and_53_days_after_the_lapse() {
    assert_eq!(deletion_date(NOW), NOW + 60 * DAY);
    assert_eq!(final_warning_due(NOW), NOW + 53 * DAY);
}

/// A provider that, as the first event asks it about the subscription, lets a second event
/// run to its end: the first then goes on with the record it read before the second began,
/// as two events handled at the same moment do.
struct AnotherEventFirst<'a> {
    world: &'a World,
    answered: std::cell::Cell<bool>,
}

impl Provider for AnotherEventFirst<'_> {
    async fn subscription(&self, id: &str) -> Result<ProviderSub> {
        if !self.answered.replace(true) {
            self.world.lapse().reconcile(id, NOW).await?;
        }
        self.world.provider.subscription(id).await
    }

    async fn checkout(&self, id: &str) -> Result<crate::traits::Checkout> {
        self.world.provider.checkout(id).await
    }
}

#[tokio::test]
async fn two_events_handled_at_once_send_the_lapse_notice_once() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    let provider = AnotherEventFirst {
        world: &w,
        answered: std::cell::Cell::new(false),
    };
    let first = Lapse {
        provider: &provider,
        api: &w.api,
        mailer: &w.mailer,
        store: &w.store,
    };
    first.reconcile(ID, NOW).await.unwrap();

    assert_eq!(
        *w.mailer.sent.borrow(),
        [format!("lapse ana@example.com {}", NOW + 60 * DAY)],
        "one notice, not one per event"
    );
    assert_eq!(w.store.record(ID).lapse_warned_at, Some(NOW));
}

#[tokio::test]
async fn a_notice_that_could_not_be_sent_is_sent_by_the_next_event() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    *w.mailer.down.borrow_mut() = true;
    assert!(w.lapse().reconcile(ID, NOW).await.is_err());
    assert_eq!(
        w.store.record(ID).lapse_warned_at,
        None,
        "the claim is given back"
    );

    *w.mailer.down.borrow_mut() = false;
    w.lapse().reconcile(ID, NOW + 1).await.unwrap();
    w.lapse().reconcile(ID, NOW + 2).await.unwrap();
    assert_eq!(w.mailer.sent.borrow().len(), 1);
}

#[tokio::test]
async fn a_payment_after_a_lapse_lets_the_next_lapse_be_noticed_again() {
    let w = World::new();
    w.provider(Plan::Gb500, Status::Cancelled { effective_at: NOW });
    w.lapse().reconcile(ID, NOW).await.unwrap();
    w.provider(Plan::Gb500, Status::Active);
    w.lapse().reconcile(ID, NOW + DAY).await.unwrap();
    assert_eq!(w.store.record(ID).lapse_warned_at, None);

    w.provider(
        Plan::Gb500,
        Status::Cancelled {
            effective_at: NOW + 2 * DAY,
        },
    );
    w.lapse().reconcile(ID, NOW + 2 * DAY).await.unwrap();
    assert_eq!(w.mailer.sent.borrow().len(), 2);
}
