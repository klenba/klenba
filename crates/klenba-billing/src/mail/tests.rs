use super::*;
use crate::FINAL_WARNING_DAYS;
use crate::plan::{Period, Plan};

fn customer() -> Subscription {
    Subscription::new(
        "sub_1",
        "ana",
        "ana@example.com",
        Plan::Gb500,
        Period::Monthly,
    )
}

#[test]
fn dates_are_utc_days() {
    assert_eq!(utc_date(0), "1970-01-01");
    assert_eq!(utc_date(86_399), "1970-01-01");
    assert_eq!(utc_date(86_400), "1970-01-02");
    assert_eq!(utc_date(1_709_164_800), "2024-02-29");
    assert_eq!(utc_date(1_709_251_199), "2024-02-29");
    assert_eq!(utc_date(1_709_251_200), "2024-03-01");
    assert_eq!(utc_date(1_800_000_000), "2027-01-15");
    assert_eq!(utc_date(4_102_444_800), "2100-01-01");
    assert_eq!(utc_date(-1), "1969-12-31");
}

#[test]
fn the_invite_carries_the_code_the_username_and_how_to_use_them() {
    let m = invite_message("ana@example.com", "ana", &"ab".repeat(16), 1_800_000_000);
    assert_eq!(m.to, "ana@example.com");
    assert!(m.body.contains(&"ab".repeat(16)));
    assert!(m.body.contains("Your username is ana."));
    assert!(m.body.contains("until 2027-01-15"));
    assert!(m.body.contains("klenba signup https://api.klenba.app"));
    assert!(m.body.contains("24 recovery words"));
    assert!(m.body.contains("nobody at klenba can recover your account"));
}

#[test]
fn the_lapse_mail_says_read_only_the_date_and_that_deletion_is_final() {
    let m = lapse_message(&customer(), 1_800_000_000);
    assert_eq!(m.to, "ana@example.com");
    assert!(m.subject.contains("2027-01-15"));
    assert!(m.body.contains("read-only"));
    assert!(m.body.contains("download everything"));
    assert!(m.body.contains("deleted on that day"));
    assert!(m.body.contains("2027-01-15"));
    assert!(m.body.contains("60 days"));
    assert!(m.body.contains("cannot be undone"));
    assert!(m.body.contains(SUPPORT));
}

#[test]
fn the_last_reminder_says_the_date_and_that_downloads_still_work() {
    let m = final_warning_message(&customer(), 1_800_000_000);
    assert!(m.subject.starts_with("Last reminder"));
    assert!(m.subject.contains("2027-01-15"));
    assert!(m.body.contains("2027-01-15"));
    assert!(m.body.contains("cannot be undone"));
    assert!(m.body.contains("download everything"));
    assert!(m.body.contains(SUPPORT));
}

#[test]
fn the_mail_is_plain_text_with_a_paragraph_to_a_line() {
    for m in [
        invite_message("a@b.c", "ana", "code", 0),
        lapse_message(&customer(), 0),
        final_warning_message(&customer(), 0),
    ] {
        assert!(!m.body.contains('<'), "no markup: {}", m.subject);
        for paragraph in m.body.split("\n\n") {
            assert!(
                !paragraph.trim_end().contains('\n') || paragraph.contains("klenba signup"),
                "a hard-wrapped paragraph in {}: {paragraph}",
                m.subject
            );
        }
        assert!(!m.subject.contains('\n'));
    }
}

/// What the mail promises is the policy the terms on the site state.
#[test]
fn the_mail_and_the_terms_say_the_same_numbers() {
    let terms = include_str!("../../../../site/public/terms.html");
    assert!(
        terms.contains(&format!("{GRACE_DAYS} days")),
        "grace period"
    );
    assert!(
        terms.contains(&format!("{FINAL_WARNING_DAYS} days before")),
        "last warning"
    );
    assert!(terms.contains("read-only"));
    assert!(terms.contains("cannot be undone"));
}

/// Both warnings send a lapsed customer to the returning path, not to a person, and keep
/// support for a code that does not arrive.
#[test]
fn the_warnings_name_the_returning_path_and_keep_support_as_the_fallback() {
    for m in [
        lapse_message(&customer(), 1_800_000_000),
        final_warning_message(&customer(), 1_800_000_000),
    ] {
        assert!(m.body.contains(RETURN_URL), "{}", m.subject);
        assert!(m.body.contains("\"I'm returning\""), "{}", m.subject);
        assert!(m.body.contains("code to this address"), "{}", m.subject);
        assert!(m.body.contains("back as you left them"), "{}", m.subject);
        assert!(m.body.contains("code does not arrive"), "{}", m.subject);
        assert!(m.body.contains(SUPPORT), "{}", m.subject);
        assert!(
            !m.body.contains("To keep your files, write to"),
            "{}: support is no longer the way back",
            m.subject
        );
    }
}

/// The address the mail names is a page the site has.
#[test]
fn the_returning_path_is_a_page_on_the_site() {
    let page = RETURN_URL
        .strip_prefix("https://klenba.app/")
        .expect("the site's address");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public")
        .join(format!("{page}.html"));
    assert!(file.exists(), "{} has no page", file.display());
}

#[test]
fn the_name_taken_mail_keeps_the_payment_and_carries_the_token_after_a_hash() {
    let m = name_taken_message("ana@example.com", "TOKEN123");
    assert_eq!(m.to, "ana@example.com");
    assert!(m.body.contains(&format!("{CHOOSE_NAME_URL}#TOKEN123")));
    assert!(m.body.contains("Your payment is kept"));
    assert!(m.body.contains(SUPPORT));
    assert!(!m.body.contains("refund"), "no refund is on offer");
    assert!(
        !m.subject.contains("TOKEN123"),
        "the token is not in the subject"
    );
    assert!(!m.body.contains('<'));
}

/// Written with `\` line continuations, a message keeps no indentation of the source: the
/// return code's once came with nine spaces before every line.
#[test]
fn no_message_is_indented_or_spaced_out_by_the_source() {
    let who = customer();
    let messages = [
        lapse_message(&who, 1_800_000_000),
        final_warning_message(&who, 1_800_000_000),
        return_code_message(&who, "ABCDEFGH"),
        invite_message("ana@example.com", "ana", "0123", 1_800_000_000),
        name_taken_message("ana@example.com", "TOKEN"),
    ];
    for message in messages {
        for line in message.body.lines() {
            assert!(!line.starts_with(' '), "{}: {line:?}", message.subject);
            assert!(!line.contains("  "), "{}: {line:?}", message.subject);
        }
    }
}
