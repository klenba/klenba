//! The hosted service's deletion Worker (the `hosted-service` change, D7 and D8): a daily
//! cron with no public route that deletes accounts lapsed for 60 days. It holds the
//! deletion token (disable and delete) and no credential that can create accounts or set
//! quotas. It has no fetch handler, so nothing can reach it.
//!
//! Until the Paddle client exists its provider reports an error for every subscription,
//! which the rules treat as "do not delete": the pass runs, deletes nothing and says so.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use klenba_billing::cloudflare::{D1Store, FetchHttp};
use klenba_billing::deletion::{Deletion, Report};
use klenba_billing::http::AdminClient;
use klenba_billing::{Checkout, Error, Provider, ProviderSub};
use worker::{Date, Env, ScheduleContext, ScheduledEvent, console_error, console_log, event};

/// Whether a pass only lists what it would delete: unless the setting is exactly `false`.
/// A missing setting, a typo or an empty one cannot make the Worker delete.
pub fn dry_run(setting: Option<&str>) -> bool {
    setting != Some("false")
}

/// What a pass did, for the log: counts and subscription IDs, never a username or an
/// address.
pub fn describe(report: &Report, dry_run: bool) -> String {
    let mode = if dry_run { "dry run" } else { "live" };
    let ids = |ids: &[String]| ids.join(", ");
    let mut text = format!(
        "deletion pass ({mode}): {} deleted, {} would be deleted, {} skipped, {} failed",
        report.deleted.len(),
        report.would_delete.len(),
        report.skipped.len(),
        report.failed.len(),
    );
    if !report.deleted.is_empty() {
        text.push_str(&format!("; deleted: {}", ids(&report.deleted)));
    }
    if !report.would_delete.is_empty() {
        text.push_str(&format!("; would delete: {}", ids(&report.would_delete)));
    }
    for (id, error) in &report.failed {
        text.push_str(&format!("; {id} failed: {error}"));
    }
    text
}

/// The payment provider, until its client is written: no subscription can be read, so
/// none is deleted (the rules re-read the provider before every deletion).
struct NotConfigured;

impl Provider for NotConfigured {
    async fn subscription(&self, _subscription_id: &str) -> klenba_billing::Result<ProviderSub> {
        Err(Error("the payment provider is not set up yet".into()))
    }

    async fn checkout(&self, _subscription_id: &str) -> klenba_billing::Result<Checkout> {
        Err(Error("the payment provider is not set up yet".into()))
    }
}

fn setting(env: &Env, name: &str) -> Option<String> {
    env.var(name).ok().map(|v| v.to_string())
}

/// The daily cron trigger (`wrangler.toml`).
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    console_error_panic_hook::set_once();
    let (Some(api), Some(token)) = (
        setting(&env, "KLENBA_API_URL"),
        setting(&env, "KLENBA_DELETION_TOKEN").filter(|t| !t.is_empty()),
    ) else {
        console_error!("no API address or deletion token is set: nothing was done");
        return;
    };
    let store = match D1Store::new(&env, "DB") {
        Ok(store) => store,
        Err(e) => {
            console_error!("{e}: nothing was done");
            return;
        }
    };
    let dry = dry_run(setting(&env, "DRY_RUN").as_deref());
    let deletion = Deletion {
        provider: &NotConfigured,
        api: &AdminClient::new(FetchHttp::new(&api, &token)),
        store: &store,
    };
    let now = (Date::now().as_millis() / 1000) as i64;
    match deletion.run(now, dry).await {
        Ok(report) => console_log!("{}", describe(&report, dry)),
        Err(e) => console_error!("the deletion pass stopped: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_word_false_turns_the_dry_run_off() {
        assert!(!dry_run(Some("false")));
        for setting in [
            None,
            Some(""),
            Some("true"),
            Some("False"),
            Some("0"),
            Some("no"),
        ] {
            assert!(dry_run(setting), "{setting:?}");
        }
    }

    #[test]
    fn the_log_line_names_subscriptions_and_nothing_personal() {
        let report = Report {
            deleted: vec!["sub_1".into()],
            would_delete: vec!["sub_2".into()],
            skipped: vec![],
            failed: vec![("sub_3".into(), Error("the provider is down".into()))],
        };
        let line = describe(&report, false);
        assert_eq!(
            line,
            "deletion pass (live): 1 deleted, 1 would be deleted, 0 skipped, 1 failed; \
             deleted: sub_1; would delete: sub_2; sub_3 failed: the provider is down"
        );
        assert!(describe(&Report::default(), true).starts_with("deletion pass (dry run): 0 "));
    }
}
