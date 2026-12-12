use super::*;
use crate::Situation;
use cyberspine_core::{Availability, PrivacyLevel};

fn request() -> Request {
    Request {
        current: Situation::Peak,
        prior: None,
        availability: Availability::Observed,
        privacy: PrivacyLevel::Internal,
    }
}

fn bounds() -> Bounds {
    Bounds {
        max_tokens: 3,
        deadline: Instant::now() + MAX_TIMEOUT,
        cancellation: Cancellation::default(),
    }
}

fn fixture(script: Script) -> (Guard<Fake>, mpsc::Receiver<()>) {
    let (fake, started) = Fake::new(script);
    (Guard::new(fake), started)
}

fn rejected(report: Report, expected: Outcome) {
    assert_eq!(report.outcome, expected);
    assert!(report.generated_tokens.is_none());
    assert!(report.response.is_none());
}

#[test]
fn validates_observed_and_reported_usage_before_releasing_output() {
    let mut exact = bounds();
    exact.max_tokens = 2;
    let report = fixture(Script::Report(Some(2))).0.run(request(), exact);
    assert_eq!(report.outcome, Outcome::Completed);
    assert_eq!(report.generated_tokens, Some(2));
    assert_eq!(report.response.unwrap().decision, crate::Decision::Escalate);
    for (usage, code) in [
        (None, Outcome::UsageInvalid),
        (Some(0), Outcome::UsageInvalid),
        (Some(1), Outcome::UsageInvalid),
        (Some(3), Outcome::UsageInvalid),
        (Some(4), Outcome::OverCap),
        (Some(u32::MAX), Outcome::OverCap),
    ] {
        let (mut guard, _) = fixture(Script::Report(usage));
        rejected(guard.run(request(), bounds()), code);
        assert!(guard.worker.is_none());
    }
    // A false final count cannot hide emission beyond the cap.
    let mut small = bounds();
    small.max_tokens = 1;
    rejected(
        fixture(Script::Report(Some(1))).0.run(request(), small),
        Outcome::OverCap,
    );
}

#[test]
fn valid_json_without_completion_and_oversized_streams_are_discarded() {
    for script in [Script::NoFinish, Script::Oversized] {
        rejected(
            fixture(script).0.run(request(), bounds()),
            Outcome::InvalidOutput,
        );
    }
}

#[test]
fn expired_cancelled_and_zero_budget_do_not_dispatch() {
    let (mut guard, rx) = fixture(Script::Slow(Duration::from_secs(2)));
    let cancelled = bounds();
    cancelled.cancellation.cancel();
    rejected(guard.run(request(), cancelled), Outcome::Cancelled);
    rejected(
        guard.run(
            request(),
            Bounds {
                deadline: Instant::now(),
                ..bounds()
            },
        ),
        Outcome::Deadline,
    );
    rejected(
        guard.run(
            request(),
            Bounds {
                max_tokens: 0,
                ..bounds()
            },
        ),
        Outcome::OverCap,
    );
    assert!(rx.try_recv().is_err());
    assert!(guard.worker.is_none());
}

#[test]
fn cooperative_cancel_stops_promptly_and_uncooperative_completion_is_counted() {
    for (script, ignored) in [
        (Script::Slow(Duration::from_secs(2)), false),
        (Script::IgnoreCancel, true),
    ] {
        let (mut guard, started) = fixture(script);
        let call = bounds();
        let cancel = call.cancellation.clone();
        let canceller = thread::spawn(move || {
            started.recv_timeout(MAX_TIMEOUT).unwrap();
            let now = Instant::now();
            cancel.cancel();
            now
        });
        let report = guard.run(request(), call);
        let cancelled_at = canceller.join().unwrap();
        assert!(cancelled_at.elapsed() < Duration::from_millis(500));
        rejected(report, Outcome::Cancelled);
        assert!(guard.worker.is_none());
        assert_eq!(guard.adapter.observed_stop(), !ignored);
        assert_eq!(guard.discarded(), usize::from(ignored));
    }
}

#[test]
fn absolute_deadline_stops_partial_stream_and_discards_late_completion() {
    for (script, ignored) in [(Script::PartialStall, false), (Script::IgnoreCancel, true)] {
        let (mut guard, started) = fixture(script);
        let deadline = Instant::now() + Duration::from_millis(100);
        let call = Bounds {
            deadline,
            ..bounds()
        };
        let cancel = call.cancellation.clone();
        rejected(guard.run(request(), call), Outcome::Deadline);
        started.try_recv().unwrap();
        assert!(cancel.is_cancelled());
        assert!(Instant::now() >= deadline);
        assert!(deadline.elapsed() < Duration::from_millis(500));
        assert!(guard.worker.is_none());
        assert_eq!(guard.discarded(), usize::from(ignored));
    }
}

#[test]
fn audit_codes_are_payload_free() {
    for (code, label) in [
        (Outcome::Completed, "completed"),
        (Outcome::Deadline, "deadline"),
        (Outcome::Cancelled, "cancelled"),
        (Outcome::UsageInvalid, "usage-invalid"),
        (Outcome::OverCap, "over-cap"),
        (Outcome::InvalidOutput, "invalid-output"),
        (Outcome::Unavailable, "unavailable"),
    ] {
        assert_eq!(serde_json::to_value(code).unwrap(), label);
    }
}

#[test]
fn adapter_receives_effective_bounds_and_a_fresh_meter_each_call() {
    struct Probe(mpsc::Sender<Bounds>);
    impl Adapter for Probe {
        fn generate(
            &self,
            _: Request,
            bounds: &Bounds,
            emit: &mut dyn FnMut(&[u8]) -> bool,
        ) -> Finish {
            self.0.send(bounds.clone()).unwrap();
            assert!(emit(br#"{"assessment":"low","decision":"quiet"}"#));
            Finish::Complete(Some(1))
        }
    }
    let (tx, rx) = mpsc::channel();
    let mut guard = Guard::new(Probe(tx));
    for (cap, duration) in [(1, Duration::from_secs(1)), (u32::MAX, MAX_TIMEOUT * 2)] {
        let call = Bounds {
            max_tokens: cap,
            deadline: Instant::now() + duration,
            ..bounds()
        };
        let report = guard.run(request(), call.clone());
        assert_eq!(report.outcome, Outcome::Completed);
        assert_eq!(report.generated_tokens, Some(1));
        let received = rx.try_recv().unwrap();
        assert_eq!(received.max_tokens, cap.min(MAX_GENERATED_TOKENS));
        if duration <= MAX_TIMEOUT {
            assert_eq!(received.deadline, call.deadline);
        } else {
            assert!(received.deadline <= Instant::now() + MAX_TIMEOUT);
        }
        call.cancellation.cancel();
        assert!(received.cancellation.is_cancelled());
        assert!(guard.worker.is_none());
    }
}
