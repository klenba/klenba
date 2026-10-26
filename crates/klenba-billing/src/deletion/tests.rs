use super::*;
use crate::plan::{Period, Plan};
use crate::record::Subscription;
use crate::testing::{FakeApi, FakeProvider, MemStore};
use crate::traits::{ProviderSub, Status};

const NOW: i64 = 1_800_000_000;
const GB: u64 = 1_000_000_000;

struct World {
    provider: FakeProvider,
    api: FakeApi,
    store: MemStore,
}

impl World {
    fn new() -> World {
        World {
            provider: FakeProvider::default(),
            api: FakeApi::default(),
            store: MemStore::default(),
        }
    }

    /// An account lapsed `lapsed_days_ago` days ago, warned `warned_days_ago` days ago (if
    /// at all), whose subscription the provider reports as `status`.
    fn account(
        &self,
        name: &str,
        lapsed_days_ago: i64,
        warned_days_ago: Option<i64>,
        status: Status,
    ) -> String {
        let id = format!("sub_{name}");
        let mut record = Subscription::new(
            &id,
            name,
            &format!("{name}@example.com"),
            Plan::Gb100,
            Period::Monthly,
        );
        record.lapsed_at = Some(NOW - lapsed_days_ago * DAY);
        record.lapse_warned_at = Some(NOW - lapsed_days_ago * DAY);
        record.final_warned_at = warned_days_ago.map(|d| NOW - d * DAY);
        record.last_usage_bytes = 42 * GB;
        self.store.insert(record);
        self.api.add_user(name, 42 * GB, Some(42 * GB));
        self.provider.set(
            &id,
            ProviderSub {
                plan: Plan::Gb100,
                period: Period::Monthly,
                status,
            },
        );
        id
    }

    fn deletion(&self) -> Deletion<'_, FakeProvider, FakeApi, MemStore> {
        Deletion {
            provider: &self.provider,
            api: &self.api,
            store: &self.store,
        }
    }
}

fn cancelled() -> Status {
    Status::Cancelled {
        effective_at: NOW - 100 * DAY,
    }
}

#[tokio::test]
async fn an_account_lapsed_for_60_days_and_warned_is_disabled_deleted_and_logged() {
    let w = World::new();
    let id = w.account("ana", 60, Some(7), cancelled());
    let report = w.deletion().run(NOW, false).await.unwrap();

    assert_eq!(report.deleted, std::slice::from_ref(&id));
    assert!(!w.api.has_user("ana"));
    assert_eq!(*w.api.calls.borrow(), ["disable ana", "delete ana"]);
    assert_eq!(w.store.record(&id).deleted_at, Some(NOW));
    let log = w.store.log.borrow();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].username, "ana");
    assert_eq!(log[0].usage_bytes, 42 * GB);
    assert_eq!(log[0].deleted_at, NOW);
}

#[tokio::test]
async fn a_deleted_account_is_not_deleted_again() {
    let w = World::new();
    w.account("ana", 90, Some(30), cancelled());
    w.deletion().run(NOW, false).await.unwrap();
    let report = w.deletion().run(NOW + DAY, false).await.unwrap();
    assert_eq!(report, Report::default());
    assert_eq!(w.store.log.borrow().len(), 1);
}

#[tokio::test]
async fn an_account_inside_the_grace_period_is_left_alone() {
    let w = World::new();
    let id = w.account("ana", 59, Some(8), cancelled());
    let report = w.deletion().run(NOW, false).await.unwrap();
    assert_eq!(report.skipped, [(id, Skip::NotDue)]);
    assert!(w.api.has_user("ana"));
    assert!(w.api.calls.borrow().is_empty());
}

#[tokio::test]
async fn an_account_not_warned_a_week_ago_is_left_alone() {
    let w = World::new();
    let never = w.account("never", 70, None, cancelled());
    let late = w.account("late", 70, Some(6), cancelled());
    let report = w.deletion().run(NOW, false).await.unwrap();

    assert_eq!(
        report.skipped,
        [(late, Skip::NotWarned), (never, Skip::NotWarned)]
    );
    assert!(w.api.has_user("never") && w.api.has_user("late"));
    assert!(w.api.calls.borrow().is_empty());
}

#[tokio::test]
async fn an_account_the_provider_reports_as_paid_for_is_never_deleted() {
    let w = World::new();
    let active = w.account("active", 70, Some(10), Status::Active);
    let retrying = w.account("retrying", 70, Some(10), Status::Retrying);
    let renewed = w.account(
        "renewed",
        70,
        Some(10),
        Status::Cancelled {
            effective_at: NOW + DAY,
        },
    );
    let report = w.deletion().run(NOW, false).await.unwrap();

    assert!(report.deleted.is_empty());
    let mut skipped = report.skipped;
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    let mut expected = vec![
        (active, Skip::PaidFor),
        (retrying, Skip::PaidFor),
        (renewed, Skip::PaidFor),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(skipped, expected);
    assert!(w.api.calls.borrow().is_empty());
    assert!(w.store.log.borrow().is_empty());
}

#[tokio::test]
async fn a_dry_run_lists_the_account_and_changes_nothing() {
    let w = World::new();
    let id = w.account("ana", 60, Some(7), cancelled());
    let before = w.store.record(&id);
    let report = w.deletion().run(NOW, true).await.unwrap();

    assert_eq!(report.would_delete, std::slice::from_ref(&id));
    assert!(report.deleted.is_empty());
    assert!(w.api.has_user("ana"));
    assert!(w.api.calls.borrow().is_empty());
    assert!(w.store.log.borrow().is_empty());
    assert_eq!(w.store.record(&id), before);
}

#[tokio::test]
async fn a_provider_that_is_down_deletes_nothing() {
    let w = World::new();
    w.account("ana", 60, Some(7), cancelled());
    *w.provider.down.borrow_mut() = true;
    let report = w.deletion().run(NOW, false).await.unwrap();

    assert_eq!(report.failed.len(), 1);
    assert!(report.deleted.is_empty());
    assert!(w.api.has_user("ana"));
}

#[tokio::test]
async fn a_failed_delete_is_logged_as_an_attempt_and_left_to_the_next_pass() {
    let w = World::new();
    let ana = w.account("ana", 60, Some(7), cancelled());
    let bob = w.account("bob", 60, Some(7), cancelled());
    // `ana` is gone from the server already: disabling her fails, bob's goes through.
    w.api.users.borrow_mut().retain(|u| u.username != "ana");
    let report = w.deletion().run(NOW, false).await.unwrap();

    assert_eq!(report.deleted, [bob]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, ana);
    assert_eq!(w.store.record(&ana).deleted_at, None);
    assert_eq!(w.store.log.borrow().len(), 1, "only bob's");
}

#[tokio::test]
async fn nothing_is_deleted_once_the_log_cannot_be_written() {
    let w = World::new();
    let id = w.account("ana", 60, Some(7), cancelled());
    *w.store.log_down.borrow_mut() = true;
    assert!(w.deletion().run(NOW, false).await.is_err());

    // The account is disabled, and its data is intact: the next pass finishes the job.
    assert_eq!(*w.api.calls.borrow(), ["disable ana"]);
    assert!(w.api.has_user("ana"));
    assert_eq!(w.store.record(&id).deleted_at, None);
}

/// A provider that, as the pass asks it about an account, lets a customer return: the
/// change lands after the pass read its list and before it disables anyone.
struct ReturnsDuringTheCall<'a> {
    inner: &'a FakeProvider,
    store: &'a MemStore,
    change: fn(&MemStore, &str),
}

impl Provider for ReturnsDuringTheCall<'_> {
    async fn subscription(&self, id: &str) -> Result<ProviderSub> {
        let answer = self.inner.subscription(id).await;
        (self.change)(self.store, id);
        answer
    }

    async fn checkout(&self, id: &str) -> Result<crate::traits::Checkout> {
        self.inner.checkout(id).await
    }
}

async fn pass_during_which(w: &World, change: fn(&MemStore, &str)) -> crate::deletion::Report {
    let provider = ReturnsDuringTheCall {
        inner: &w.provider,
        store: &w.store,
        change,
    };
    Deletion {
        provider: &provider,
        api: &w.api,
        store: &w.store,
    }
    .run(NOW, false)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_return_that_clears_the_lapse_during_the_pass_is_not_undone_by_it() {
    let w = World::new();
    let id = w.account("ana", 60, Some(7), cancelled());
    let report = pass_during_which(&w, |store, id| {
        let mut record = store.record(id);
        record.lapsed_at = None;
        store.insert(record);
    })
    .await;

    assert_eq!(report.skipped, [(id, Skip::Returned)]);
    assert!(report.deleted.is_empty() && report.failed.is_empty());
    assert!(w.api.calls.borrow().is_empty(), "nobody was disabled");
    assert!(w.api.has_user("ana"));
    assert!(w.store.log.borrow().is_empty());
}

#[tokio::test]
async fn a_return_that_gives_the_name_to_a_new_subscription_during_the_pass_is_not_undone() {
    let w = World::new();
    let id = w.account("ana", 60, Some(7), cancelled());
    let report = pass_during_which(&w, |store, id| {
        let mut old = store.record(id);
        old.deleted_at = Some(NOW);
        store.insert(old);
        store.insert(Subscription::new(
            "sub_new",
            "ana",
            "ana@example.com",
            Plan::Gb100,
            Period::Monthly,
        ));
    })
    .await;

    assert_eq!(report.skipped, [(id, Skip::Returned)]);
    assert!(w.api.calls.borrow().is_empty());
    assert!(w.api.has_user("ana"));
}
