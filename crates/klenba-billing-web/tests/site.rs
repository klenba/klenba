//! The site's checkout pages and the Worker's settings agree: the prices the page opens are
//! the prices the Worker reads, and the terms are on the page above the button that pays.

use std::collections::BTreeSet;
use std::path::PathBuf;

fn page(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn price_ids(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("pri_") {
        let id: String = rest[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        rest = &rest[at + id.len()..];
        found.insert(id);
    }
    found
}

#[test]
fn the_checkout_opens_exactly_the_prices_the_worker_reads() {
    let wrangler =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wrangler.toml"))
            .unwrap();
    let line = wrangler
        .lines()
        .find(|l| l.starts_with("PADDLE_PRICES"))
        .expect("PADDLE_PRICES is set");
    let worker = price_ids(line);
    assert_eq!(worker.len(), 6);
    assert_eq!(price_ids(&page("checkout.html")), worker);
}

#[test]
fn the_terms_are_on_the_checkout_above_the_button_that_pays() {
    let html = page("checkout.html");
    let button = html.find("id=\"pay\"").expect("a pay button");
    for words in [
        "Lost keys cannot be recovered",
        "read-only",
        "After 60 days without a successful payment",
        "Deleted data leaves our backups within 14 days",
        "merchant of record",
    ] {
        let at = html
            .find(words)
            .unwrap_or_else(|| panic!("the page lacks {words:?}"));
        assert!(at < button, "{words:?} comes after the button");
    }
}

#[test]
fn the_checkout_says_what_the_pricing_page_says_about_losing_files() {
    let pricing = page("pricing.html");
    let checkout = page("checkout.html");
    for sentence in [
        "Your files are encrypted so that we cannot read them. If you lose both your password and your 24-word recovery key, your files are gone for good.",
        "After 60 days without a successful payment, your account and all of its data are deleted, and this cannot be undone. If you pay again before then, your plan comes back.",
        "It is removed from live storage straight away.",
    ] {
        assert!(pricing.contains(sentence), "pricing: {sentence}");
        assert!(checkout.contains(sentence), "checkout: {sentence}");
    }
}

#[test]
fn the_page_after_paying_gives_the_signup_command_and_the_recovery_words_warning() {
    let html = page("welcome.html");
    assert!(html.contains("klenba signup https://api.klenba.app"));
    assert!(html.contains("24 recovery words"));
    assert!(html.contains("shows the code once"));
}

#[test]
fn neither_page_is_for_search_engines_yet() {
    for name in ["checkout.html", "welcome.html", "choose-name.html"] {
        assert!(
            page(name).contains(r#"<meta name="robots" content="noindex">"#),
            "{name}"
        );
    }
}

#[test]
fn the_transaction_id_is_kept_in_the_fragment_and_sent_in_a_body() {
    let checkout = page("checkout.html");
    let welcome = page("welcome.html");
    assert!(checkout.contains(r#"location.href = "/welcome#" +"#));
    assert!(welcome.contains("location.hash"));
    assert!(!welcome.contains("?txn") && !welcome.contains("search"));
}

#[test]
fn the_checkout_has_the_returning_path_that_the_emails_tell_a_customer_to_choose() {
    use klenba_billing::plan::{Period, Plan};
    use klenba_billing::{Subscription, mail};

    let customer = Subscription::new(
        "sub_1",
        "ana",
        "ana@example.com",
        Plan::Gb100,
        Period::Monthly,
    );
    let notices = [
        mail::lapse_message(&customer, 1_800_000_000),
        mail::final_warning_message(&customer, 1_800_000_000),
    ];
    let html = page("checkout.html");
    for notice in notices {
        assert!(
            notice.body.contains("choose \"I'm returning\""),
            "{}",
            notice.subject
        );
    }
    assert!(html.contains("I'm returning"), "the page keeps the words");
    // The page calls the routes the Worker has, and carries the token the payment attaches by.
    for needed in ["/v1/return/ask", "/v1/return/check", "return_token"] {
        assert!(html.contains(needed), "{needed}");
    }
}

#[test]
fn the_link_in_the_name_taken_email_opens_a_page_that_chooses_another_name() {
    use klenba_billing::mail;

    let link = mail::name_taken_message("ana@example.com", "TOKEN").body;
    assert!(
        link.contains(&format!("{}#TOKEN", mail::CHOOSE_NAME_URL)),
        "{link}"
    );
    assert_eq!(mail::CHOOSE_NAME_URL, "https://klenba.app/choose-name");

    // The token stays in the fragment and goes to the Worker in a body, like the transaction's ID.
    let choose = page("choose-name.html");
    let script = page("choose.js");
    assert!(choose.contains("location.hash") && choose.contains("/choose.js"));
    assert!(script.contains("/v1/choose-name"));
    assert!(!choose.contains("location.search") && !script.contains("location.search"));

    // The page after paying offers the same form with the token the Worker gave it.
    let welcome = page("welcome.html");
    assert!(welcome.contains("setUpChoose(body.token"));
    assert!(welcome.contains("/choose.js"));
}
