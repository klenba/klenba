use super::*;

const SECRET: &str = "pdl_ntfset_test_secret";
const BODY: &[u8] = br#"{"event_type":"transaction.completed"}"#;
const TS: i64 = 1_700_000_000;

/// `printf '%s' '1700000000:{"event_type":"transaction.completed"}' | openssl dgst -sha256
/// -hmac pdl_ntfset_test_secret`: made by another implementation, so that a shared
/// misreading of the format cannot pass.
const KNOWN: &str = "38b15987fb0978e13dfea3cdba0382d5f8d4cba5f4479727c3fc2e9a276e2bcd";

fn header(ts: i64, h1: &str) -> String {
    format!("ts={ts};h1={h1}")
}

#[test]
fn a_signature_made_by_another_implementation_verifies() {
    assert_eq!(verify(SECRET, Some(&header(TS, KNOWN)), BODY, TS), Ok(()));
}

#[test]
fn no_header_is_missing() {
    assert_eq!(verify(SECRET, None, BODY, TS), Err(Rejected::Missing));
}

#[test]
fn a_wrong_secret_is_a_mismatch() {
    assert_eq!(
        verify("another", Some(&header(TS, KNOWN)), BODY, TS),
        Err(Rejected::Mismatch)
    );
    assert_eq!(
        verify("", Some(&header(TS, KNOWN)), BODY, TS),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn a_changed_body_is_a_mismatch() {
    let changed = br#"{"event_type":"transaction.completed" }"#;
    assert_eq!(
        verify(SECRET, Some(&header(TS, KNOWN)), changed, TS),
        Err(Rejected::Mismatch)
    );
    assert_eq!(
        verify(SECRET, Some(&header(TS, KNOWN)), b"", TS),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn a_changed_time_is_a_mismatch() {
    assert_eq!(
        verify(SECRET, Some(&header(TS + 1, KNOWN)), BODY, TS),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn a_signature_of_the_body_alone_does_not_pass() {
    // `openssl dgst -sha256 -hmac` of the body alone: as if the time were left out of what
    // is signed.
    let body_only = "8196b8a29e250674c16a7189b343c60091a2ff43468fc1730f442b9e40f986e5";
    assert_eq!(
        verify(SECRET, Some(&header(TS, body_only)), BODY, TS),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn headers_that_are_not_ts_and_h1_are_malformed() {
    for bad in [
        "",
        "garbage",
        "ts=1700000000",
        &format!("h1={KNOWN}"),
        &format!("ts=soon;h1={KNOWN}"),
        "ts=1700000000;h1=",
        "ts=1700000000;h1=not-hex",
        "ts=1700000000;h1=abc",
        &format!("TS=1700000000;H1={KNOWN}"),
    ] {
        assert_eq!(
            verify(SECRET, Some(bad), BODY, TS),
            Err(Rejected::Malformed),
            "{bad:?}"
        );
    }
}

#[test]
fn capital_letters_in_the_hex_are_the_same_signature() {
    assert_eq!(
        verify(SECRET, Some(&header(TS, &KNOWN.to_uppercase())), BODY, TS),
        Ok(())
    );
}

#[test]
fn a_second_signature_may_be_the_one_that_matches() {
    let wrong = "0".repeat(64);
    for header in [
        format!("ts={TS};h1={wrong};h1={KNOWN}"),
        format!("ts={TS};h1={KNOWN};h1={wrong}"),
    ] {
        assert_eq!(verify(SECRET, Some(&header), BODY, TS), Ok(()), "{header}");
    }
    assert_eq!(
        verify(
            SECRET,
            Some(&format!("ts={TS};h1={wrong};h1={wrong}")),
            BODY,
            TS
        ),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn the_time_may_differ_by_five_minutes_either_way_and_no_more() {
    let signed = header(TS, KNOWN);
    for now in [TS - TOLERANCE, TS, TS + TOLERANCE] {
        assert_eq!(verify(SECRET, Some(&signed), BODY, now), Ok(()), "{now}");
    }
    for now in [TS - TOLERANCE - 1, TS + TOLERANCE + 1] {
        assert_eq!(
            verify(SECRET, Some(&signed), BODY, now),
            Err(Rejected::Stale),
            "{now}"
        );
    }
}

#[test]
fn a_wrong_signature_is_a_mismatch_before_it_is_stale() {
    assert_eq!(
        verify(
            SECRET,
            Some(&header(TS, &"0".repeat(64))),
            BODY,
            TS + 10_000
        ),
        Err(Rejected::Mismatch)
    );
}

#[test]
fn the_signer_the_tests_use_agrees_with_the_other_implementation() {
    assert_eq!(sign(SECRET, TS, BODY), KNOWN);
}
