use super::*;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn millis(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A machine that has finished its first cycle at `t0`, plus the clocks.
fn settled() -> (Machine, Instant, SystemTime) {
    let (t0, w0) = (Instant::now(), SystemTime::UNIX_EPOCH + secs(1_800_000_000));
    let mut m = Machine::new(Timing::default(), t0, w0);
    assert!(m.start(t0), "a cycle at start");
    m.done(t0, w0, Ok(()));
    (m, t0, w0)
}

fn offline(reason: &str, retry_after: Option<u64>) -> Failure {
    Failure::Offline {
        reason: reason.into(),
        retry_after: retry_after.map(secs),
    }
}

#[test]
fn a_cycle_at_start_then_the_safety_timer() {
    let (m, t0, w0) = settled();
    assert_eq!(m.state(), DaemonState::Idle);
    assert_eq!(m.last_success(), Some(w0));
    assert_eq!(
        m.next(),
        Some(t0 + secs(600)),
        "a full cycle every 10 minutes"
    );
}

#[test]
fn changes_wait_for_quiet() {
    let (mut m, t0, _) = settled();
    let t1 = t0 + secs(5);
    m.changed(t1);
    m.changed(t1 + secs(1));
    m.changed(t1 + millis(1500));
    assert_eq!(
        m.next(),
        Some(t1 + millis(3500)),
        "2 seconds after the last change"
    );
    assert!(!m.start(t1 + secs(3)));
    assert!(m.start(t1 + millis(3500)));
}

#[test]
fn a_steady_stream_of_changes_waits_at_most_30_seconds() {
    let (mut m, t0, _) = settled();
    let t1 = t0 + secs(5);
    for i in 0..40 {
        m.changed(t1 + secs(i));
        if m.start(t1 + secs(i)) {
            assert_eq!(i, 30, "started 30 seconds after the first change");
            return;
        }
    }
    panic!("never started");
}

#[test]
fn a_commit_on_the_server_starts_a_cycle_at_once() {
    let (mut m, t0, _) = settled();
    let t1 = t0 + secs(42);
    m.remote(t1);
    assert!(m.start(t1));
}

#[test]
fn waking_from_sleep_starts_a_cycle() {
    let (mut m, t0, w0) = settled();
    m.tick(t0 + secs(1), w0 + secs(1));
    m.tick(t0 + secs(2), w0 + secs(2));
    assert!(!m.start(t0 + secs(2)), "an ordinary second");
    // The monotonic clock stood still for the two hours the lid was shut.
    m.tick(t0 + secs(3), w0 + secs(2 * 3600));
    assert!(m.start(t0 + secs(3)));
}

#[test]
fn a_change_during_a_cycle_leads_to_one_more() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(10);
    m.remote(t1);
    assert!(m.start(t1));
    assert_eq!(m.state(), DaemonState::Syncing);
    m.changed(t1 + secs(1));
    m.changed(t1 + secs(2));
    m.remote(t1 + secs(3));
    assert_eq!(m.next(), None, "nothing starts while a cycle runs");
    m.done(t1 + secs(4), w0, Ok(()));
    assert!(m.start(t1 + secs(4)), "one more cycle, straight after");
    m.done(t1 + secs(5), w0, Ok(()));
    assert_eq!(m.next(), Some(t1 + secs(605)), "and only one");
}

#[test]
fn offline_backs_off_and_recovers() {
    let (mut m, t0, w0) = settled();
    let mut now = t0 + secs(1);
    m.remote(now);
    let mut waits = Vec::new();
    for _ in 0..8 {
        assert!(m.start(now));
        m.done(
            now,
            w0 + secs(1),
            Err(offline("cannot reach the server", None)),
        );
        let next = m.next().unwrap();
        waits.push(next.duration_since(now).as_secs());
        now = next;
    }
    assert_eq!(waits, vec![1, 2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(m.state(), DaemonState::Offline);
    assert_eq!(m.since(), w0 + secs(1), "since the first failure");

    // The server asks for longer.
    assert!(m.start(now));
    m.done(now, w0, Err(offline("too many attempts", Some(90))));
    assert_eq!(m.next(), Some(now + secs(90)));

    // A change in the folder retries at once.
    m.changed(now + secs(5));
    assert!(m.start(now + secs(5)));
    m.done(now + secs(5), w0 + secs(99), Ok(()));
    assert_eq!(m.state(), DaemonState::Idle);
    assert_eq!(m.reason(), None);

    // Backoff starts again from a second.
    let later = now + secs(20);
    m.remote(later);
    assert!(m.start(later));
    m.done(later, w0, Err(offline("cannot reach the server", None)));
    assert_eq!(m.next(), Some(later + secs(1)));
}

#[test]
fn a_missing_folder_is_checked_every_30_seconds() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(3);
    m.remote(t1);
    assert!(m.start(t1));
    m.done(
        t1,
        w0 + secs(3),
        Err(Failure::Folder("the synced folder is missing".into())),
    );
    assert_eq!(m.state(), DaemonState::Paused);
    assert_eq!(m.reason(), Some("the synced folder is missing"));
    assert_eq!(m.since(), w0 + secs(3));
    assert_eq!(m.next(), Some(t1 + secs(30)));
}

#[test]
fn a_mass_deletion_waits_for_a_person() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(3);
    m.remote(t1);
    assert!(m.start(t1));
    m.done(
        t1,
        w0,
        Err(Failure::NeedsConfirmation("would delete 40".into())),
    );
    assert_eq!(m.state(), DaemonState::Paused);
    assert_eq!(m.next(), Some(t1 + secs(600)), "no busy retrying");
    // The person confirms with `klenba sync --allow-deletes`: the server moves on.
    m.remote(t1 + secs(90));
    assert!(m.start(t1 + secs(90)));
    m.done(t1 + secs(91), w0, Ok(()));
    assert_eq!(m.state(), DaemonState::Idle);
}

#[test]
fn signed_out_stops_for_good() {
    let (mut m, t0, w0) = settled();
    m.remote(t0 + secs(1));
    assert!(m.start(t0 + secs(1)));
    m.changed(t0 + secs(2));
    m.done(
        t0 + secs(2),
        w0,
        Err(Failure::SignedOut("signed out".into())),
    );
    assert_eq!(m.state(), DaemonState::Stopped);
    assert_eq!(m.next(), None, "not even for the change during the cycle");
    m.remote(t0 + secs(3));
    assert!(!m.start(t0 + secs(3)));
}

#[test]
fn failures_by_kind() {
    let kind = |kind| Failure::of(&Error::new(kind, "why"));
    assert_eq!(
        kind(ErrorKind::NeedsConfirmation),
        Failure::NeedsConfirmation("why".into())
    );
    assert_eq!(kind(ErrorKind::Folder), Failure::Folder("why".into()));
    assert!(matches!(kind(ErrorKind::Auth), Failure::SignedOut(r) if r.contains("klenba start")));
    assert!(matches!(
        kind(ErrorKind::NotSignedIn),
        Failure::SignedOut(_)
    ));
    assert!(
        matches!(kind(ErrorKind::KeyStore), Failure::Offline { reason, .. } if reason.starts_with("waiting for the keychain"))
    );
    for other in [ErrorKind::Unreachable, ErrorKind::Server, ErrorKind::Other] {
        assert_eq!(kind(other), offline("why", None));
    }
}

#[test]
fn an_unwatched_folder_is_scanned_every_minute() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(7);
    m.set_watched(false, t1);
    assert_eq!(m.next(), Some(t1 + secs(60)));
    assert!(m.start(t1 + secs(60)));
    m.done(t1 + secs(61), w0, Ok(()));
    assert_eq!(
        m.next(),
        Some(t1 + secs(121)),
        "every minute while unwatched"
    );

    m.set_watched(true, t1 + secs(62));
    assert!(m.start(t1 + secs(121)));
    m.done(t1 + secs(122), w0, Ok(()));
    assert_eq!(m.next(), Some(t1 + secs(722)), "back to every 10 minutes");
}

/// Offline at full backoff: a network change retries at once, not a minute later.
#[test]
fn a_network_change_retries_at_once_while_offline() {
    let (mut m, t0, w0) = settled();
    let mut t = t0 + secs(1);
    // Fail until the backoff reaches its 60-second cap.
    for _ in 0..8 {
        m.changed(t);
        assert!(m.start(m.next().unwrap().max(t)));
        t = m.next().unwrap_or(t).max(t);
        m.done(t, w0, Err(offline("no route", None)));
    }
    assert!(m.offline());
    assert_eq!(m.next(), Some(t + secs(60)), "at full backoff");
    let changed = t + secs(5);
    m.network_changed(changed);
    assert_eq!(m.next(), Some(changed), "a retry at once");
    assert!(m.start(changed));
    m.done(changed, w0, Ok(()));
    assert!(!m.offline());
}

/// A server that asked for a pause still gets it.
#[test]
fn a_network_change_waits_for_the_server_to_allow_it() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(1);
    m.changed(t1);
    assert!(m.start(t1 + secs(2)));
    m.done(t1 + secs(2), w0, Err(offline("slow down", Some(120))));
    let asked = t1 + secs(122);
    assert_eq!(m.next(), Some(asked));
    m.network_changed(t1 + secs(10));
    assert_eq!(m.next(), Some(asked), "not before the server allows");
}

/// Online, a network change is nobody's business.
#[test]
fn a_network_change_while_online_starts_nothing() {
    let (mut m, t0, _) = settled();
    let before = m.next();
    m.network_changed(t0 + secs(5));
    assert_eq!(m.next(), before);
}

/// A change during a retry leads to one more, once the retry ends.
#[test]
fn a_network_change_during_a_retry_leads_to_one_more() {
    let (mut m, t0, w0) = settled();
    let t1 = t0 + secs(1);
    m.changed(t1);
    assert!(m.start(t1 + secs(2)));
    m.done(t1 + secs(2), w0, Err(offline("no route", None)));
    let retry = m.next().unwrap();
    assert!(m.start(retry));
    m.network_changed(retry + millis(500));
    m.done(retry + secs(1), w0, Err(offline("no route", None)));
    assert_eq!(
        m.next(),
        Some(retry + secs(1)),
        "at once, not after the backoff"
    );
}
