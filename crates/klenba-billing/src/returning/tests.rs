use super::*;
use crate::plan::{Period, Plan};
use crate::record::Subscription;
use crate::testing::{FakeMailer, FakeRandom, MemCodes, MemStore};

const NOW: i64 = 1_800_000_000;

/// The first code the fake randomness makes: its bytes 0 to 7.
const FIRST: &str = "ABCDEFGH";

struct World {
    codes: MemCodes,
    store: MemStore,
    mailer: FakeMailer,
    random: FakeRandom,
}

impl World {
    /// `ana`, lapsed, with her address on file.
    fn new() -> World {
        let w = World {
            codes: MemCodes::default(),
            store: MemStore::default(),
            mailer: FakeMailer::default(),
            random: FakeRandom::default(),
        };
        w.account("sub_1", "ana", "ana@example.com", true);
        w
    }

    fn account(&self, id: &str, username: &str, email: &str, lapsed: bool) {
        let mut record = Subscription::new(id, username, email, Plan::Gb500, Period::Monthly);
        record.lapsed_at = lapsed.then_some(NOW - 1_000);
        self.store.insert(record);
    }

    fn returning(&self) -> Returning<'_, MemCodes, MemStore, FakeMailer, FakeRandom> {
        Returning {
            codes: &self.codes,
            store: &self.store,
            mailer: &self.mailer,
            random: &self.random,
        }
    }

    fn sent(&self) -> Vec<String> {
        self.mailer.sent.borrow().clone()
    }
}

#[tokio::test]
async fn a_code_goes_to_the_address_on_the_lapsed_account() {
    let w = World::new();
    assert_eq!(w.returning().ask("ana", NOW).await.unwrap(), Asked::Sent);
    assert_eq!(
        w.sent(),
        [format!("code ana@example.com {FIRST} {}", NOW + CODE_TTL)]
    );
    let kept = w.codes.codes.borrow()["ana"].clone();
    assert_eq!(kept.email, "ana@example.com");
    assert_eq!(kept.code.len(), CODE_LEN);
    assert_eq!((kept.tries, kept.token), (0, None));
}

#[tokio::test]
async fn a_code_is_made_of_symbols_that_are_not_mistaken_for_each_other() {
    let w = World::new();
    for byte in 0..=255u8 {
        *w.random.next.borrow_mut() = byte;
        w.returning().ask("ana", NOW).await.unwrap();
        w.codes.requests.borrow_mut().clear();
        let code = w.codes.codes.borrow()["ana"].code.clone();
        assert!(
            code.bytes().all(|b| ALPHABET.contains(&b)),
            "{code}: not from the alphabet"
        );
        assert!(!code.contains(['0', 'O', '1', 'I']), "{code}");
    }
}

#[tokio::test]
async fn nothing_is_sent_for_an_account_that_cannot_be_returned_to() {
    let w = World::new();
    w.account("sub_2", "bob", "bob@example.com", false);
    w.account("sub_3", "cy", "cy@example.com", true);
    let mut deleted = w.store.record("sub_3");
    deleted.deleted_at = Some(NOW - 10);
    w.store.insert(deleted);

    for username in ["bob", "cy", "nobody", "", "Ana", "a/b", "ana "] {
        assert_eq!(
            w.returning().ask(username, NOW).await.unwrap(),
            Asked::NotEligible,
            "{username:?}"
        );
    }
    assert!(w.sent().is_empty());
    assert!(w.codes.codes.borrow().is_empty());
}

#[tokio::test]
async fn a_deleted_accounts_name_with_a_new_lapsed_owner_is_the_new_owners() {
    let w = World::new();
    let mut old = w.store.record("sub_1");
    old.deleted_at = Some(NOW - 10);
    w.store.insert(old);
    w.account("sub_9", "ana", "new@example.com", true);
    w.returning().ask("ana", NOW).await.unwrap();
    assert!(w.sent()[0].contains("new@example.com"));
}

#[tokio::test]
async fn a_username_gets_three_codes_an_hour() {
    let w = World::new();
    for _ in 0..MAX_CODES_PER_USERNAME {
        assert_eq!(w.returning().ask("ana", NOW).await.unwrap(), Asked::Sent);
    }
    assert_eq!(
        w.returning().ask("ana", NOW + 60).await.unwrap(),
        Asked::Limited
    );
    assert_eq!(w.sent().len(), 3);
    // Once an hour has passed since those three, the count has room again.
    assert_eq!(
        w.returning().ask("ana", NOW + WINDOW + 1).await.unwrap(),
        Asked::Sent
    );
}

#[tokio::test]
async fn the_limit_counts_unknown_usernames_too() {
    let w = World::new();
    for _ in 0..MAX_CODES_PER_USERNAME {
        assert_eq!(
            w.returning().ask("nobody", NOW).await.unwrap(),
            Asked::NotEligible
        );
    }
    // The same answer from the limit as from an account that is lapsed.
    assert_eq!(
        w.returning().ask("nobody", NOW).await.unwrap(),
        Asked::Limited
    );
}

#[tokio::test]
async fn an_address_gets_five_codes_an_hour_whatever_usernames_it_holds() {
    let w = World::new();
    for n in 0..MAX_CODES_PER_ADDRESS {
        w.account(
            &format!("sub_x{n}"),
            &format!("u{n}"),
            "Shared@Example.com",
            true,
        );
        assert_eq!(
            w.returning().ask(&format!("u{n}"), NOW).await.unwrap(),
            Asked::Sent
        );
    }
    w.account("sub_y", "u9", "shared@example.com", true);
    assert_eq!(
        w.returning().ask("u9", NOW).await.unwrap(),
        Asked::Limited,
        "the case of the address does not matter"
    );
    assert_eq!(w.sent().len(), MAX_CODES_PER_ADDRESS as usize);
}

#[tokio::test]
async fn asking_again_replaces_the_code_and_renews_the_tries() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    for _ in 0..3 {
        r.check("ana", "WRONG123", NOW).await.unwrap();
    }
    r.ask("ana", NOW).await.unwrap();
    let second = w.codes.codes.borrow()["ana"].clone();
    assert_ne!(second.code, FIRST);
    assert_eq!(second.tries, 0);
    assert_eq!(
        r.check("ana", FIRST, NOW).await.unwrap(),
        Checked::Refused,
        "the first code no longer works"
    );
    assert!(matches!(
        r.check("ana", &second.code, NOW).await.unwrap(),
        Checked::Verified(_)
    ));
}

#[tokio::test]
async fn the_right_code_gives_a_token() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    let Checked::Verified(token) = r.check("ana", FIRST, NOW + 60).await.unwrap() else {
        panic!("refused");
    };
    assert_eq!(token.len(), 26);
    assert!(r.holds("ana", &token, NOW + 120).await.unwrap());
}

#[tokio::test]
async fn the_code_is_read_as_a_person_types_it() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    assert!(matches!(
        r.check("ana", " abcd-efgh ", NOW).await.unwrap(),
        Checked::Verified(_)
    ));
}

#[tokio::test]
async fn a_wrong_code_is_refused_and_counts_a_try() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    assert_eq!(
        r.check("ana", "ZZZZZZZZ", NOW).await.unwrap(),
        Checked::Refused
    );
    assert_eq!(w.codes.codes.borrow()["ana"].tries, 1);
    assert_eq!(
        r.check("ana", "ABCD", NOW).await.unwrap(),
        Checked::Refused,
        "a short code is a wrong one"
    );
}

#[tokio::test]
async fn the_fifth_wrong_try_ends_the_code_even_for_the_right_one_after() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    for _ in 0..MAX_TRIES {
        assert_eq!(
            r.check("ana", "ZZZZZZZZ", NOW).await.unwrap(),
            Checked::Refused
        );
    }
    assert!(w.codes.codes.borrow().is_empty(), "the code is gone");
    assert_eq!(r.check("ana", FIRST, NOW).await.unwrap(), Checked::Refused);
}

#[tokio::test]
async fn the_fifth_try_can_still_be_the_right_one() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    for _ in 0..MAX_TRIES - 1 {
        r.check("ana", "ZZZZZZZZ", NOW).await.unwrap();
    }
    assert!(matches!(
        r.check("ana", FIRST, NOW).await.unwrap(),
        Checked::Verified(_)
    ));
}

#[tokio::test]
async fn tries_beyond_the_fifth_are_refused_when_the_code_is_still_there() {
    // As when five tries are made together and the code was not yet removed.
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    w.codes.codes.borrow_mut().get_mut("ana").unwrap().tries = MAX_TRIES;
    assert_eq!(r.check("ana", FIRST, NOW).await.unwrap(), Checked::Refused);
}

#[tokio::test]
async fn a_code_works_for_fifteen_minutes() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    assert!(matches!(
        r.check("ana", FIRST, NOW + CODE_TTL).await.unwrap(),
        Checked::Verified(_)
    ));

    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    assert_eq!(
        r.check("ana", FIRST, NOW + CODE_TTL + 1).await.unwrap(),
        Checked::Refused
    );
    assert!(w.codes.codes.borrow().is_empty());
}

#[tokio::test]
async fn no_code_asked_for_is_refused() {
    let w = World::new();
    assert_eq!(
        w.returning().check("ana", FIRST, NOW).await.unwrap(),
        Checked::Refused
    );
    assert_eq!(
        w.returning().check("not a name", FIRST, NOW).await.unwrap(),
        Checked::Refused
    );
}

#[tokio::test]
async fn a_code_that_was_used_cannot_be_used_again() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    r.check("ana", FIRST, NOW).await.unwrap();
    assert_eq!(r.check("ana", FIRST, NOW).await.unwrap(), Checked::Refused);
}

#[tokio::test]
async fn a_code_for_an_account_that_has_since_returned_or_been_deleted_is_refused() {
    for change in [
        |r: &mut Subscription| r.lapsed_at = None,
        |r: &mut Subscription| r.deleted_at = Some(NOW + 1),
    ] {
        let w = World::new();
        let r = w.returning();
        r.ask("ana", NOW).await.unwrap();
        let mut record = w.store.record("sub_1");
        change(&mut record);
        w.store.insert(record);
        assert_eq!(r.check("ana", FIRST, NOW).await.unwrap(), Checked::Refused);
        assert!(w.codes.codes.borrow().is_empty());
    }
}

#[tokio::test]
async fn a_token_is_for_its_username_and_for_a_day() {
    let w = World::new();
    w.account("sub_2", "bob", "bob@example.com", true);
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    let Checked::Verified(token) = r.check("ana", FIRST, NOW).await.unwrap() else {
        panic!("refused");
    };
    assert!(!r.holds("ana", "A".repeat(26).as_str(), NOW).await.unwrap());
    assert!(!r.holds("ana", "", NOW).await.unwrap());
    assert!(!r.holds("bob", &token, NOW).await.unwrap());
    assert!(r.holds("ana", &token, NOW + TOKEN_TTL).await.unwrap());
    assert!(!r.holds("ana", &token, NOW + TOKEN_TTL + 1).await.unwrap());
}

#[tokio::test]
async fn a_code_not_yet_entered_is_not_a_token() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    assert!(!r.holds("ana", FIRST, NOW).await.unwrap());
    assert!(!r.holds("ana", "", NOW).await.unwrap());
}

#[tokio::test]
async fn a_token_is_used_up_only_when_it_is_spent() {
    let w = World::new();
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    let Checked::Verified(token) = r.check("ana", FIRST, NOW).await.unwrap() else {
        panic!("refused");
    };
    // Looking at it again, as an event handled twice does, still finds it.
    assert!(r.holds("ana", &token, NOW).await.unwrap());
    assert!(r.holds("ana", &token, NOW).await.unwrap());
    r.spend("ana").await.unwrap();
    assert!(!r.holds("ana", &token, NOW).await.unwrap());
}

#[tokio::test]
async fn a_code_that_could_not_be_mailed_is_not_kept() {
    let w = World::new();
    *w.mailer.down.borrow_mut() = true;
    let asked = w.returning().ask("ana", NOW).await.unwrap();
    assert!(matches!(asked, Asked::Failed(_)), "{asked:?}");
    assert!(w.codes.codes.borrow().is_empty());
}

#[test]
fn the_return_mail_names_the_code_and_what_it_allows() {
    let mut record = Subscription::new(
        "sub_1",
        "ana",
        "ana@example.com",
        Plan::Gb500,
        Period::Monthly,
    );
    record.lapsed_at = Some(NOW);
    let m = crate::mail::return_code_message(&record, FIRST);
    assert_eq!(m.to, "ana@example.com");
    assert!(m.body.contains(FIRST));
    assert!(m.body.contains("account ana"));
    assert!(m.body.contains("15 minutes"));
    assert!(m.body.contains("5 tries"));
    assert!(m.body.contains("If it was not you, ignore this message"));
    assert!(!m.body.contains('<'));
    assert!(!m.subject.contains('\n'));
}

#[test]
fn comparing_does_not_stop_at_the_first_difference() {
    assert!(same("ABCDEFGH", "ABCDEFGH"));
    assert!(!same("ABCDEFGH", "ABCDEFGX"));
    assert!(!same("ABCDEFGH", "ABCDEFG"));
    assert!(!same("", "A"));
    assert!(same("", ""));
}

#[tokio::test]
async fn a_token_outlives_the_clearing_of_old_requests() {
    let w = World::new();
    w.account("sub_2", "bob", "bob@example.com", true);
    let r = w.returning();
    r.ask("ana", NOW).await.unwrap();
    let Checked::Verified(token) = r.check("ana", FIRST, NOW).await.unwrap() else {
        panic!("refused");
    };
    // Another customer's request, hours later, clears what is old: not this token.
    r.ask("bob", NOW + 5 * 3_600).await.unwrap();
    assert!(r.holds("ana", &token, NOW + 5 * 3_600).await.unwrap());
    // A day after the code was entered it is cleared.
    r.ask("bob", NOW + TOKEN_TTL + 1).await.unwrap();
    assert!(!r.holds("ana", &token, NOW + TOKEN_TTL + 1).await.unwrap());
    assert!(w.codes.codes.borrow().get("ana").is_none());
}
