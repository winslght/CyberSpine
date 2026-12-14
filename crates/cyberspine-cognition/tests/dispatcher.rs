use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, Connectivity, Power, SessionLock,
    dispatcher::{DispatcherDisposition, DispatcherFailure, DispatcherFallback, DispatcherSeat},
    situation::{SituationDecision, SituationJudge, SituationReason, SituationTelemetry},
};

const ONLINE: CoarseContext = CoarseContext {
    activity: Activity::Active,
    session_lock: SessionLock::Unlocked,
    connectivity: Connectivity::Online,
    power: Power::Ac,
};
const OFFLINE: CoarseContext = CoarseContext {
    connectivity: Connectivity::Offline,
    ..ONLINE
};

fn sample(context: CoarseContext, valid_until_ms: i64) -> SituationTelemetry {
    SituationTelemetry::Sample {
        context,
        valid_until_ms,
    }
}

#[test]
fn dispatcher_cannot_promote_quiet_or_override_recovery() {
    let mut seat = DispatcherSeat::default();
    let first = seat.step(0, sample(ONLINE, 5_000), false, true);
    assert_eq!(first.assessment.decision, SituationDecision::Quiet);
    assert_eq!(first.draft, None);
    assert_eq!(
        seat.finish(1, first.request.unwrap(), Ok(b"escalate:offline_sustained")),
        DispatcherDisposition::Vetoed
    );

    seat.step(9_999, sample(OFFLINE, 15_000), false, true);
    let recovery = seat.step(10_000, sample(ONLINE, 15_000), false, true);
    assert_eq!(recovery.assessment.reason, SituationReason::Recovering);
    assert_eq!(recovery.assessment.decision, SituationDecision::Watch);
    assert_eq!(recovery.draft, None);
    assert_eq!(
        seat.finish(
            10_001,
            recovery.request.unwrap(),
            Ok(b"quiet:context_clear")
        ),
        DispatcherDisposition::Vetoed
    );
}

#[test]
fn unavailable_timeout_and_malformed_have_named_fallback_and_retry_backoff() {
    use DispatcherFailure::*;
    for (reply, expected, code) in [
        (Err(Unavailable), Unavailable, "unavailable"),
        (Err(Timeout), Timeout, "timeout"),
        (Err(Malformed), Malformed, "malformed"),
    ] {
        let mut seat = DispatcherSeat::default();
        for sent_at in [0, 10_000, 20_000, 30_000, 40_000] {
            let step = seat.step(sent_at, sample(ONLINE, sent_at + 5_000), false, true);
            assert_eq!(step.assessment.decision, SituationDecision::Quiet);
            assert_eq!(step.draft, None);
            let fallback = DispatcherFallback::Failed(expected);
            assert_eq!(fallback.code(), code);
            assert_eq!(
                seat.finish(sent_at + 1, step.request.unwrap(), reply),
                DispatcherDisposition::RulesOnly(fallback)
            );
        }

        let step = seat.step(50_000, sample(ONLINE, 55_000), false, true);
        assert_eq!(step.request, Err(DispatcherFallback::Backoff));
        assert_eq!(step.assessment.reason, SituationReason::ContextClear);

        let step = seat.step(56_001, sample(ONLINE, 61_001), false, true);
        assert_eq!(
            seat.finish(56_002, step.request.unwrap(), Ok(b"quiet:context_clear")),
            DispatcherDisposition::Agreed
        );
        assert!(
            seat.step(66_001, sample(ONLINE, 71_001), false, true)
                .request
                .is_ok()
        );
    }
}

#[test]
fn malformed_bytes_and_inconsistent_codes_are_rejected() {
    for reply in [
        &b""[..],
        b"run:open_workspace",
        b"watch:made_up_reason",
        b"quiet:offline_sustained",
        b"quiet:context_clear\n",
        b"quiet:context_clear:extra",
        b"quiet:context_clear\0",
        b"\xff",
        &[b'x'; 33],
    ] {
        let mut seat = DispatcherSeat::default();
        let step = seat.step(0, sample(ONLINE, 5_000), false, true);
        assert_eq!(
            seat.finish(1, step.request.unwrap(), Ok(reply)),
            DispatcherDisposition::RulesOnly(DispatcherFallback::Failed(
                DispatcherFailure::Malformed
            ))
        );
        assert_eq!(step.assessment.decision, SituationDecision::Quiet);
        assert_eq!(step.draft, None);
    }
}

#[test]
fn deadline_is_exclusive_and_bounded_by_sample_validity() {
    for (valid_until_ms, exclusive_deadline) in [(600, 600), (5_000, 2_000)] {
        let mut seat = DispatcherSeat::default();
        let request = seat
            .step(0, sample(ONLINE, valid_until_ms), false, true)
            .request
            .unwrap();
        assert_eq!(request.context(), ONLINE);
        assert_eq!(request.budget().deadline_ms, exclusive_deadline);
        assert_eq!(request.budget().max_reply_bytes, 32);
        assert_eq!(
            seat.finish(exclusive_deadline, request, Ok(b"quiet:context_clear")),
            DispatcherDisposition::RulesOnly(DispatcherFallback::Failed(
                DispatcherFailure::Timeout
            ))
        );
    }

    let mut seat = DispatcherSeat::default();
    let request = seat
        .step(0, sample(ONLINE, 5_000), false, true)
        .request
        .unwrap();
    let next = seat.step(1_000, sample(ONLINE, 6_000), false, true);
    assert_eq!(next.request, Err(DispatcherFallback::BudgetExhausted));
    assert_eq!(
        seat.finish(1_999, request, Ok(b"quiet:context_clear")),
        DispatcherDisposition::Agreed
    );
}

#[test]
fn disclosure_admission_and_local_checks_control_dispatch() {
    let mut seat = DispatcherSeat::default();
    let telemetry = sample(ONLINE, 5_000);
    assert_eq!(
        seat.step(0, telemetry, false, false).request,
        Err(DispatcherFallback::DisclosureDenied)
    );
    for (now, telemetry, cooldown) in [
        (1, telemetry, true),
        (2, SituationTelemetry::Empty, false),
        (3, SituationTelemetry::Unavailable, false),
        (4, sample(ONLINE, 4), false),
        (5, sample(CoarseContext::default(), 100), false),
        (
            6,
            sample(
                CoarseContext {
                    session_lock: SessionLock::Locked,
                    ..ONLINE
                },
                100,
            ),
            false,
        ),
        (
            7,
            sample(
                CoarseContext {
                    activity: Activity::Idle { long: true },
                    ..ONLINE
                },
                100,
            ),
            false,
        ),
        (8, sample(OFFLINE, 100), false),
    ] {
        assert_eq!(
            seat.step(now, telemetry, cooldown, true).request,
            Err(DispatcherFallback::Ineligible)
        );
    }
    assert!(seat.step(9, telemetry, false, true).request.is_ok());
    assert_eq!(
        seat.step(9, telemetry, false, true).request,
        Err(DispatcherFallback::Ineligible)
    );
}

#[test]
fn late_advice_cannot_cross_context_changes_or_consume_a_new_request() {
    let mut seat = DispatcherSeat::default();
    let old = seat
        .step(0, sample(ONLINE, 5_000), false, true)
        .request
        .unwrap();
    let replacement_context = CoarseContext {
        power: Power::Battery,
        ..ONLINE
    };
    let replacement = seat
        .step(10_000, sample(replacement_context, 15_000), false, true)
        .request
        .unwrap();
    assert_eq!(
        seat.finish(10_001, old, Ok(b"quiet:context_clear")),
        DispatcherDisposition::RulesOnly(DispatcherFallback::Superseded)
    );
    assert_eq!(
        seat.finish(10_002, replacement, Ok(b"quiet:context_clear")),
        DispatcherDisposition::Agreed
    );

    let request = seat
        .step(20_000, sample(ONLINE, 25_000), false, true)
        .request
        .unwrap();
    seat.step(20_001, sample(ONLINE, 25_000), false, false);
    seat.step(20_002, sample(ONLINE, 25_000), false, true);
    assert_eq!(
        seat.finish(20_003, request, Ok(b"quiet:context_clear")),
        DispatcherDisposition::RulesOnly(DispatcherFallback::Superseded)
    );
}

#[test]
fn rules_only_matches_situation_judge_through_hysteresis_and_draft_cooldown() {
    let mut seat = DispatcherSeat::default();
    let mut baseline = SituationJudge::default();
    let mut drafts = 0;
    for (now, context, cooldown) in [
        (0, ONLINE, false),
        (1, OFFLINE, false),
        (2, OFFLINE, false),
        (3, OFFLINE, true),
        (4, OFFLINE, false),
        (5, OFFLINE, false),
        (6, ONLINE, false),
        (7, ONLINE, false),
        (8, OFFLINE, false),
        (9, OFFLINE, false),
        (10, OFFLINE, false),
        (11, ONLINE, false),
        (12, ONLINE, false),
        (60_002, OFFLINE, false),
        (60_003, OFFLINE, false),
        (60_004, OFFLINE, false),
    ] {
        let telemetry = sample(context, now + 5_000);
        let step = seat.step(now, telemetry, cooldown, true);
        assert_eq!(
            (step.assessment, step.draft),
            baseline.step_with_telemetry_and_draft(now, telemetry, cooldown)
        );
        if let Ok(request) = step.request {
            assert_eq!(
                seat.finish(now, request, Err(DispatcherFailure::Unavailable)),
                DispatcherDisposition::RulesOnly(DispatcherFallback::Failed(
                    DispatcherFailure::Unavailable
                ))
            );
        }
        drafts += usize::from(step.draft.is_some());
    }
    assert_eq!(drafts, 2);
}

#[test]
fn interruption_discards_pending_advice_and_preserves_the_send_interval() {
    let mut seat = DispatcherSeat::default();
    let request = seat
        .step(0, sample(ONLINE, 5_000), false, true)
        .request
        .unwrap();
    seat.interrupt(1);
    assert_eq!(
        seat.finish(2, request, Ok(b"quiet:context_clear")),
        DispatcherDisposition::RulesOnly(DispatcherFallback::Superseded)
    );
    assert_eq!(
        seat.step(9_999, sample(ONLINE, 15_000), false, true)
            .request,
        Err(DispatcherFallback::BudgetExhausted)
    );
    assert!(
        seat.step(10_000, sample(ONLINE, 15_000), false, true)
            .request
            .is_ok()
    );
}
