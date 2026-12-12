use super::*;

const EPOCHS: Epochs = Epochs {
    consent: 7,
    policy: 5,
};
const CANARY: &str = "payload-canary-private";

struct Fixed;
impl Clock for Fixed {
    fn now_ms(&self) -> i64 {
        100
    }
    fn elapsed_ms(&self) -> u64 {
        0
    }
}

fn origin() -> Origin {
    Origin::new(Scheme::Https, "example.test", 443).unwrap()
}

fn approve(journal: &mut Journal) -> Ticket {
    let approval = Approval::seal(
        ProviderId(1),
        &origin(),
        Api::Responses,
        110,
        &serde_json::json!({"message": CANARY}),
        &mut |review| {
            assert!(String::from_utf8_lossy(review.payload).contains(CANARY));
            true
        },
    )
    .unwrap();
    journal
        .queue(
            ApprovedDispatch {
                approval,
                budget: &Budget {
                    clock: &Fixed,
                    start: 0,
                    timeout_ms: 50,
                },
                cancel: &Cancellation::default(),
                scope: &PlanScope::current(),
                created_ms: 100,
            },
            EPOCHS,
        )
        .unwrap()
}

fn allowed() -> Option<Consent> {
    Some(Consent {
        epochs: EPOCHS,
        allowed: true,
    })
}

fn send(j: &mut Journal, t: &Ticket, s: &mut FakeSink, stop: Stop) -> Verdict {
    j.attempt(
        t,
        allowed,
        Route::Direct(ProviderId(1), &origin()),
        101,
        s,
        stop,
    )
}

#[test]
fn interruption_at_each_write_boundary_burns_the_witness() {
    for stop in [
        Stop::AfterLock,
        Stop::AfterFirstByte,
        Stop::BeforeCompletion,
    ] {
        let mut journal = Journal::provision();
        let ticket = approve(&mut journal);
        let mut sink = FakeSink::default();
        assert_eq!(journal.compact(), Err(Verdict::Busy));
        assert_eq!(
            send(&mut journal, &ticket, &mut sink, stop),
            Verdict::InFlight
        );
        assert_eq!(
            journal.read().unwrap().entry.unwrap().phase.verdict(),
            Verdict::InFlight
        );
        assert_eq!(journal.compact(), Err(Verdict::Busy));
        assert_eq!(journal.recover(), Verdict::AmbiguousOutcome);
        assert_eq!(journal.recover(), Verdict::AmbiguousOutcome);
        assert_eq!(
            send(&mut journal, &ticket, &mut sink, Stop::None),
            Verdict::Replayed
        );
        journal.compact().unwrap();
        assert_eq!(
            send(&mut journal, &ticket, &mut sink, Stop::None),
            Verdict::Replayed
        );
        assert_eq!(sink.writes, usize::from(stop != Stop::AfterLock));
        assert_eq!(
            sink.bytes,
            match stop {
                Stop::AfterLock => 0,
                Stop::AfterFirstByte => 1,
                _ => ticket.approval.payload.len(),
            }
        );
    }
}

#[test]
fn completed_is_durable_and_only_fresh_review_can_repeat_identical_bytes() {
    let mut journal = Journal::provision();
    let mut sink = FakeSink::default();
    let first = approve(&mut journal);
    let mut audit = vec![journal.recover()];
    audit.push(send(&mut journal, &first, &mut sink, Stop::None));
    audit.push(journal.recover());
    audit.push(send(&mut journal, &first, &mut sink, Stop::None));
    assert_eq!(
        audit,
        [
            Verdict::Pending,
            Verdict::Completed,
            Verdict::Completed,
            Verdict::Replayed
        ]
    );
    assert!(!format!("{audit:?}").contains(CANARY));
    assert_eq!((sink.writes, sink.bytes), (1, first.approval.payload.len()));
    journal.compact().unwrap();
    assert_eq!(journal.read().unwrap().retired_through, first.sequence);
    let next = approve(&mut journal);
    assert_eq!(
        send(&mut journal, &first, &mut sink, Stop::None),
        Verdict::Replayed
    );
    assert_eq!(
        send(&mut journal, &next, &mut sink, Stop::None),
        Verdict::Completed
    );
    assert_eq!(sink.writes, 2);
}

#[test]
fn missing_torn_corrupt_or_stale_images_never_reopen_pending() {
    for fault in 0..6 {
        let mut journal = Journal::provision();
        let ticket = approve(&mut journal);
        let pending = journal.image;
        let mut sink = FakeSink::default();
        send(&mut journal, &ticket, &mut sink, Stop::AfterFirstByte);
        match fault {
            0 => journal.image = None,
            1 => journal.checkpoint = None,
            2 => {
                journal
                    .image
                    .as_mut()
                    .unwrap()
                    .entry
                    .as_mut()
                    .unwrap()
                    .phase = Phase::Pending
            }
            3 => journal.image = pending,
            4 => {
                journal.recover();
                journal.compact().unwrap();
                journal.image = pending;
            }
            _ => journal.checkpoint.as_mut().unwrap()[0] ^= 1,
        }
        assert_eq!(journal.recover(), Verdict::Corrupted);
        assert_eq!(journal.compact(), Err(Verdict::Corrupted));
        assert_eq!(
            send(&mut journal, &ticket, &mut sink, Stop::None),
            Verdict::Corrupted
        );
        assert_eq!((sink.writes, sink.bytes), (1, 1));
    }
}

#[test]
fn revocation_materializes_before_even_invalid_pending_is_evaluated() {
    let mut journal = Journal::provision();
    let ticket = approve(&mut journal);
    let mut sink = FakeSink::default();
    assert_eq!(
        journal.attempt(
            &ticket,
            || None,
            Route::Redirect,
            101,
            &mut sink,
            Stop::None
        ),
        Verdict::ConsentUnavailable
    );
    assert_eq!(journal.recover(), Verdict::Pending);
    let mut loaded = false;
    let revoked = || {
        loaded = true;
        Some(Consent {
            epochs: EPOCHS,
            allowed: false,
        })
    };
    assert_eq!(
        journal.attempt(
            &ticket,
            revoked,
            Route::Direct(ProviderId(1), &origin()),
            101,
            &mut sink,
            Stop::None
        ),
        Verdict::Aborted
    );
    assert!(loaded);
    assert_eq!(
        send(&mut journal, &ticket, &mut sink, Stop::None),
        Verdict::Replayed
    );
    assert_eq!(sink.writes, 0);
}

#[test]
fn pending_rechecks_both_epochs_seal_durable_binding_expiry_and_route() {
    for fault in [
        "policy", "consent", "bytes", "resealed", "expiry", "origin", "provider", "redirect",
    ] {
        let mut journal = Journal::provision();
        let mut ticket = approve(&mut journal);
        let mut sink = FakeSink::default();
        let mut consent = allowed().unwrap();
        let mut now = 101;
        let destination = origin();
        let wrong = Origin::new(Scheme::Https, "other.test", 443).unwrap();
        let mut route = Route::Direct(ProviderId(1), &destination);
        match fault {
            "policy" => consent.epochs.policy += 1,
            "consent" => consent.epochs.consent -= 1,
            "bytes" => ticket.approval.payload[0] ^= 1,
            "resealed" => {
                ticket.approval.payload[0] ^= 1;
                ticket.approval.binding = ticket.approval.digest();
            }
            "expiry" => now = 110,
            "origin" => route = Route::Direct(ProviderId(1), &wrong),
            "provider" => route = Route::Direct(ProviderId(2), &destination),
            _ => route = Route::Redirect,
        }
        assert_eq!(
            journal.attempt(&ticket, || Some(consent), route, now, &mut sink, Stop::None),
            Verdict::Aborted,
            "{fault}"
        );
        assert_eq!(journal.recover(), Verdict::Aborted);
        assert_eq!(sink.writes, 0);
    }
}

#[test]
fn torn_lock_never_reaches_the_sink() {
    let mut journal = Journal::provision();
    let ticket = approve(&mut journal);
    let mut sink = FakeSink::default();
    assert_eq!(
        send(&mut journal, &ticket, &mut sink, Stop::TornLock),
        Verdict::Corrupted
    );
    assert_eq!(journal.recover(), Verdict::Corrupted);
    assert_eq!(
        send(&mut journal, &ticket, &mut sink, Stop::None),
        Verdict::Corrupted
    );
    assert_eq!(sink.writes, 0);
}

#[test]
fn cancellation_while_pending_burns_the_grant() {
    let mut journal = Journal::provision();
    let ticket = approve(&mut journal);
    ticket.cancel.cancel();
    let mut sink = FakeSink::default();
    assert_eq!(
        send(&mut journal, &ticket, &mut sink, Stop::None),
        Verdict::Aborted
    );
    assert_eq!(sink.writes, 0);
}

#[test]
fn attempting_without_explicit_boot_still_retires_an_unfinished_write() {
    let mut journal = Journal::provision();
    let ticket = approve(&mut journal);
    let mut sink = FakeSink::default();
    assert_eq!(
        send(&mut journal, &ticket, &mut sink, Stop::AfterFirstByte),
        Verdict::InFlight
    );
    assert_eq!(
        journal.attempt(
            &ticket,
            || None,
            Route::Redirect,
            101,
            &mut sink,
            Stop::None
        ),
        Verdict::AmbiguousOutcome
    );
    assert_eq!(journal.recover(), Verdict::AmbiguousOutcome);
    assert_eq!((sink.writes, sink.bytes), (1, 1));
}
