use super::*;
use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, Connectivity, Power, SessionLock, situation::SituationDecision,
};
use cyberspine_topbrain::{Cancellation, Origin, TransportError};
use serde_json::{Value, json};
use std::process::Command;

const CASE: &str = "CYBERSPINE_TASK154_TEST_CASE";
const TEST_KEY: &str = "deepseek-test-only-canary";
const CANARY: &str = "C:/private/response-canary";
const NOW: ResidentClock = ResidentClock {
    unix_ms: 43_200_000,
    offset_minutes_east: 0,
};
const ONLINE: CoarseContext = CoarseContext {
    activity: Activity::Active,
    session_lock: SessionLock::Unlocked,
    connectivity: Connectivity::Online,
    power: Power::Ac,
};

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        NOW.unix_ms
    }

    fn elapsed_ms(&self) -> u64 {
        0
    }
}

struct FakeTransport {
    requests: Vec<Value>,
    reply: Option<Result<deepseek::Response, TransportError>>,
}

impl Transport for FakeTransport {
    fn send(
        &mut self,
        request: &deepseek::Request<'_>,
        remaining_ms: u64,
        _: &Cancellation,
    ) -> Result<deepseek::Response, TransportError> {
        assert!(remaining_ms <= 1_000);
        assert!(request.authorization().strip_prefix("Bearer ") == Some(TEST_KEY));
        self.requests
            .push(serde_json::from_slice(request.body).unwrap());
        self.reply.take().expect("at most one approved send")
    }
}

fn dispatch_poll(
    context: CoarseContext,
    decision: SituationDecision,
    reason: SituationReason,
) -> Poll {
    let tick = 10;
    Poll {
        now: NOW,
        tick,
        telemetry: SituationTelemetry::Sample {
            context,
            valid_until_ms: tick + 1_000,
        },
        assessment: Some(SituationAssessment { decision, reason }),
        wake_allowed: true,
        dismissal_cooldown: false,
        blocked: None,
    }
}

fn online() -> Poll {
    dispatch_poll(
        ONLINE,
        SituationDecision::Quiet,
        SituationReason::ContextClear,
    )
}

#[test]
fn current_context_brief_passes_both_disclosure_checks_for_each_availability() {
    for availability in [
        Availability::Observed,
        Availability::TemporarilyUnavailable,
        Availability::Unavailable,
    ] {
        let expires = NOW.unix_ms + 1_000;
        let brief = brief(availability, NOW.unix_ms, expires).unwrap();
        assert_eq!(
            review_projection(&brief, availability, availability, NOW.unix_ms, expires),
            Ok(())
        );
    }
}

#[test]
fn offline_keeps_local_escalation_and_unconfigured_keeps_local_quiet() {
    let mut dispatcher = Dispatcher::new(Some(Availability::Observed));
    for tick in 0..3 {
        let mut offline = dispatch_poll(
            CoarseContext {
                connectivity: Connectivity::Offline,
                ..ONLINE
            },
            if tick == 2 {
                SituationDecision::Escalate
            } else {
                SituationDecision::Watch
            },
            if tick == 2 {
                SituationReason::OfflineSustained
            } else {
                SituationReason::OfflineObserved
            },
        );
        offline.tick = tick;
        assert_eq!(
            dispatcher.decide(
                offline,
                Availability::Observed,
                || panic!("checked key offline"),
                || 11,
                |_, _, _| panic!("sent while offline")
            ),
            Audit::rules(if tick == 2 {
                "offline_sustained"
            } else {
                "offline_observed"
            }),
        );
    }
    assert_eq!(dispatcher.approval, Some(Availability::Observed));

    for (approval, reason) in [
        (None, "no_approval"),
        (Some(Availability::Observed), "not_configured"),
    ] {
        let mut dispatcher = Dispatcher::new(approval);
        assert_eq!(
            dispatcher.decide(
                online(),
                Availability::Observed,
                || false,
                || 11,
                |_, _, _| panic!("sent without configuration")
            ),
            Audit::rules(reason),
        );
    }
}

#[test]
fn quiet_and_no_wake_keeps_approval_for_the_next_eligible_wake() {
    let mut dispatcher = Dispatcher::new(Some(Availability::Observed));
    let mut poll = online();
    poll.wake_allowed = false;
    assert_eq!(
        dispatcher.decide(
            poll,
            Availability::Observed,
            || panic!("checked configuration without a wake"),
            || 11,
            |_, _, _| panic!("consulted without a wake")
        ),
        Audit::rules("no_wake"),
    );
    let mut poll = online();
    poll.tick += 1;
    let audit = dispatcher.decide(
        poll,
        Availability::Observed,
        || true,
        || 12,
        |_, _, _| {
            Ok(Some(BriefPlan {
                recommendations: vec![Advice::AskUser],
                expires_at_ms: NOW.unix_ms + 1_000,
            }))
        },
    );
    assert_eq!(audit.source, Source::CloudVetoed);
    assert_eq!(audit.reason, "context_clear");
    assert_eq!(audit.validated_response, Some(true));
    assert_eq!(dispatcher.approval, None);
}

#[test]
fn blocked_context_never_reaches_the_provider_and_revokes_launch_approval() {
    for block in [
        BlockReason::SessionLocked,
        BlockReason::SessionUnknown,
        BlockReason::QuietHours,
    ] {
        let mut dispatcher = Dispatcher::new(Some(Availability::Observed));
        let mut poll = online();
        poll.blocked = Some(block);
        assert_eq!(
            dispatcher.decide(
                poll,
                Availability::Observed,
                || panic!("checked key while blocked"),
                || 11,
                |_, _, _| panic!("sent while blocked")
            ),
            Audit::blocked(block),
        );
        let mut poll = online();
        poll.tick += 1;
        assert_eq!(
            dispatcher.decide(
                poll,
                Availability::Observed,
                || panic!("approval survived block"),
                || 12,
                |_, _, _| panic!("sent after block")
            ),
            Audit::rules("no_approval"),
        );
    }
    let mut dispatcher = Dispatcher::new(Some(Availability::Observed));
    let mut poll = dispatch_poll(
        CoarseContext {
            power: Power::Unknown,
            ..ONLINE
        },
        SituationDecision::Unjudged,
        SituationReason::UnknownContext,
    );
    assert_eq!(
        dispatcher.decide(
            poll,
            Availability::Observed,
            || panic!("checked key for unknown context"),
            || 11,
            |_, _, _| panic!("sent unknown context")
        ),
        Audit::rules("unknown_context"),
    );
    poll = online();
    poll.tick += 1;
    poll.wake_allowed = false;
    assert_eq!(
        dispatcher.decide(
            poll,
            Availability::Observed,
            || panic!("checked key without wake"),
            || 12,
            |_, _, _| panic!("sent without wake")
        ),
        Audit::rules("no_wake"),
    );
}

#[test]
fn deepseek_resident_falsifiers() {
    // Keep the existing process isolation for the provider's environment lookup.
    let test = "desktop_resident::top_brain::tests::deepseek_case";
    for (case, key, source, reason, detail) in [
        ("repeat-no-approval", None, "rule-only", "no_approval", None),
        ("absent", None, "rule-only", "not_configured", None),
        ("empty", Some(""), "rule-only", "not_configured", None),
        (
            "brief-text",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=BriefTextDisclosure field=coarse_brief rule=Sensitive"),
        ),
        (
            "request-text",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=BriefTextDisclosure field=system rule=Sensitive"),
        ),
        (
            "host-review",
            None,
            "rule-only",
            "disclosure_blocked",
            Some("block=RequestTextDisclosure field=system rule=Sensitive"),
        ),
        (
            "mismatch",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=AvailabilityMismatch"),
        ),
        (
            "wrong-provider",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=RouteMismatch"),
        ),
        (
            "wrong-origin",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=RouteMismatch"),
        ),
        (
            "locked",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=SessionLocked"),
        ),
        (
            "session-unknown",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=SessionUnknown"),
        ),
        (
            "quiet",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=QuietHours"),
        ),
        (
            "unreadable",
            Some(TEST_KEY),
            "rule-only",
            "disclosure_blocked",
            Some("block=ResidentStatusUnreadable"),
        ),
        (
            "accepted",
            Some(TEST_KEY),
            "cloud-advice-accepted",
            "context_clear",
            None,
        ),
        (
            "vetoed",
            Some(TEST_KEY),
            "cloud-advice-vetoed",
            "context_clear",
            None,
        ),
        (
            "transport",
            Some(TEST_KEY),
            "cloud-unavailable",
            "timeout",
            Some("error=Timeout"),
        ),
        (
            "http",
            Some(TEST_KEY),
            "cloud-unavailable",
            "unavailable",
            Some("error=HttpStatus"),
        ),
        (
            "malformed",
            Some(TEST_KEY),
            "cloud-unavailable",
            "malformed",
            Some("error=ForbiddenAction"),
        ),
        (
            "too-large",
            Some(TEST_KEY),
            "cloud-unavailable",
            "malformed",
            Some("error=TooLarge"),
        ),
        ("late", Some(TEST_KEY), "cloud-unavailable", "timeout", None),
    ] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", test, "--nocapture"]).env(CASE, case);
        child.env_remove(deepseek::API_KEY_ENV);
        if let Some(key) = key {
            child.env(deepseek::API_KEY_ENV, key);
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stdout}\n{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "{case}: child test did not run"
        );
        let mut line = format!("Desktop dispatcher source={source} reason={reason}");
        if let Some(detail) = detail {
            line.push_str(&format!(" {detail}"));
        }
        if !matches!(
            case,
            "repeat-no-approval" | "brief-text" | "request-text" | "host-review" | "mismatch"
        ) {
            let response = if matches!(case, "accepted" | "vetoed" | "late") {
                "validated"
            } else {
                "not_validated"
            };
            line.push_str(&format!(" approval=consumed response={response}"));
        }
        let mut expected = Vec::new();
        if matches!(
            case,
            "accepted" | "vetoed" | "transport" | "http" | "malformed" | "too-large" | "late"
        ) {
            expected.push("Desktop dispatcher consult=send_attempt provider=deepseek");
        }
        expected.push(line.as_str());
        if case == "repeat-no-approval" {
            expected.push(line.as_str());
        }
        assert_eq!(stderr.lines().collect::<Vec<_>>(), expected, "{case}");
        for private in [
            TEST_KEY,
            CANARY,
            "changes=unknown",
            "assess_uncertainty",
            "coarse escalation brief",
            "wrong-origin.invalid",
            deepseek::MODEL,
            "ask_user",
        ] {
            assert!(
                !stdout.contains(private) && !stderr.contains(private),
                "{case}"
            );
        }
    }
}

#[test]
fn deepseek_case() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    if case == "repeat-no-approval" {
        let mut dispatcher = Dispatcher::new(None);
        for tick in [10, 20] {
            let mut poll = online();
            poll.tick = tick;
            assert!(
                dispatcher
                    .prepare_logged(poll, Availability::Observed, || {
                        panic!("checked configuration without approval")
                    })
                    .is_none()
            );
        }
        return;
    }
    if case == "host-review" {
        // Shape real outbound bytes before entering the host's taint scope.
        let expires = NOW.unix_ms + 1_000;
        let brief = brief(Availability::Observed, NOW.unix_ms, expires).unwrap();
        let payload = deepseek::shape_brief(&brief, NOW.unix_ms).unwrap();
        let review = cyberspine_topbrain::Review {
            provider: PROVIDER,
            origin: &deepseek::origin(),
            api: Api::ChatCompletions,
            payload: &payload,
            expires_at_ms: expires,
        };
        let block = TaintSet::new(vec!["coarse escalation brief".into()])
            .during_plan(|| super::review(&review, Availability::Observed, Availability::Observed))
            .unwrap_err();
        Dispatcher::new(None).log(Audit::blocked(block), false);
        return;
    }
    let recommendations = match case.as_str() {
        "vetoed" => vec!["ask_user"],
        "malformed" => vec![CANARY],
        _ => Vec::new(),
    };
    let reply = match case.as_str() {
        "accepted" | "vetoed" | "malformed" | "late" => Some(Ok(deepseek::Response {
            status: 200,
            body: serde_json::to_vec(&json!({
                "id": CANARY,
                "choices": [{
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": json!({
                            "authority": "no_execution_authority",
                            "recommendations": recommendations,
                        }).to_string()
                    }
                }]
            }))
            .unwrap(),
        })),
        "transport" => Some(Err(TransportError::Timeout)),
        "too-large" => Some(Err(TransportError::TooLarge)),
        "http" => Some(Ok(deepseek::Response {
            status: 503,
            body: CANARY.as_bytes().to_vec(),
        })),
        _ => None,
    };
    let should_send = reply.is_some();
    let mut adapter = Adapter {
        recipient: if case == "wrong-provider" {
            ProviderId(2)
        } else {
            PROVIDER
        },
        origin: if case == "wrong-origin" {
            Origin::new(deepseek::origin().scheme, "wrong-origin.invalid", 443).unwrap()
        } else {
            deepseek::origin()
        },
        api: Api::ChatCompletions,
        model: deepseek::MODEL.into(),
        transport: LoggedTransport(FakeTransport {
            requests: Vec::new(),
            reply,
        }),
        clock: FixedClock,
        cancel: Cancellation::default(),
        timeout: TimeoutMs(1_000),
    };
    let poll = online();
    let mut dispatcher = Dispatcher::new(Some(if case == "mismatch" {
        Availability::Unavailable
    } else {
        Availability::Observed
    }));
    let taint = match case.as_str() {
        "brief-text" => TaintSet::new(vec!["assess_uncertainty".into()]),
        "request-text" => TaintSet::new(vec!["coarse escalation brief".into()]),
        _ => TaintSet::default(),
    };
    let audit = taint.during_plan(|| {
        dispatcher.decide(
            poll,
            Availability::Observed,
            // Let the adapter itself exercise missing and empty configuration.
            || true,
            || if case == "late" { 1_010 } else { 11 },
            |brief, deadline, approved| {
                assert_eq!(deadline, 1_010);
                assert!(brief.validate(NOW.unix_ms + 999).is_ok());
                assert!(brief.validate(NOW.unix_ms + 1_000).is_err());
                consult(
                    &mut adapter,
                    brief,
                    approved,
                    Availability::Observed,
                    |name| std::env::var_os(name),
                    || match case.as_str() {
                        "locked" => Err(BlockReason::SessionLocked),
                        "session-unknown" => Err(BlockReason::SessionUnknown),
                        "quiet" => Err(BlockReason::QuietHours),
                        "unreadable" => Err(BlockReason::ResidentStatusUnreadable),
                        _ => Ok(()),
                    },
                )
            },
        )
    });
    dispatcher.log(audit, false);
    assert_eq!(adapter.transport.0.requests.len(), usize::from(should_send));
    if let Some(request) = adapter.transport.0.requests.first() {
        assert_eq!(request["model"], deepseek::MODEL);
        assert_eq!(
            request["messages"][1]["content"],
            "changes=unknown context=observed judgment=assess_uncertainty"
        );
    }
    let mut poll = online();
    poll.tick += 10_000;
    poll.telemetry = SituationTelemetry::Sample {
        context: ONLINE,
        valid_until_ms: poll.tick + 1_000,
    };
    assert_eq!(
        dispatcher.decide(
            poll,
            Availability::Observed,
            || panic!("approval reused"),
            || 10_011,
            |_, _, _| panic!("second send")
        ),
        Audit::rules("no_approval"),
    );
}

#[test]
fn pause_cancels_in_flight_dispatch_and_waits_until_transport_returns() {
    use cyberspine_ipc::{
        ControlHandler, ControlRejectReason, ControlReply, ControlRequest, ControlState,
        ControlTarget,
    };
    use std::{
        sync::{Arc, Mutex, mpsc},
        thread,
        time::Duration,
    };

    let mut host = Host::new(NOW, None, Duration::ZERO, vec![]).unwrap();
    host.start(NOW);
    let start = Instant::now();
    let control = Control::new(Arc::new(Mutex::new(host)), start).unwrap();
    let mut dispatcher = Dispatcher::new(Some(Availability::Observed));
    let work = dispatcher
        .prepare(online(), Availability::Observed, || true)
        .unwrap();
    let flight = control.lock().unwrap().1.begin();
    let current = control.status().unwrap();
    let pause = ControlRequest {
        target: ControlTarget::PauseFull,
        revision: current.revision,
    };
    let (entered, in_provider) = mpsc::channel();
    let (release, on_release) = mpsc::channel();

    thread::scope(|scope| {
        let control_ref = &control;
        let dispatcher_ref = &mut dispatcher;
        let worker = scope.spawn(move || {
            work.run_with(
                control_ref,
                start,
                flight,
                dispatcher_ref,
                |_, control, flight, _| {
                    assert!(control.lock().unwrap().1.admits(flight));
                    entered.send(flight.clone()).unwrap();
                    on_release.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert!(flight.cancel.is_cancelled());
                    // A fake transport returns stale work regardless of cancellation.
                    Ok(Some(BriefPlan {
                        recommendations: Vec::new(),
                        expires_at_ms: NOW.unix_ms + 1_000,
                    }))
                },
            )
            .unwrap();
        });
        let stale_flight = in_provider.recv_timeout(Duration::from_secs(5)).unwrap();
        let set = |request| control.set_with_clock(request, || Some(NOW)).unwrap();
        assert_eq!(set(pause), ControlReply::Waiting);
        assert!(stale_flight.cancel.is_cancelled());
        let pausing = control.status().unwrap();
        assert_eq!(pausing.state, ControlState::Pausing);
        let repeat_pause = ControlRequest {
            revision: pausing.revision,
            ..pause
        };
        assert_eq!(set(repeat_pause), ControlReply::Waiting);
        let early_resume = ControlRequest {
            target: ControlTarget::Resume,
            revision: pausing.revision,
        };
        assert_eq!(set(early_resume), ControlReply::Waiting);
        assert!(!control.lock().unwrap().1.admits(&stale_flight));

        release.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(set(pause), ControlReply::Completed);
        assert_eq!(set(repeat_pause), ControlReply::Completed);
        let paused = control.status().unwrap();
        assert_eq!(paused.state, ControlState::Paused);
        assert_eq!(
            set(early_resume),
            ControlReply::Rejected(ControlRejectReason::Stale)
        );
        assert_eq!(
            set(ControlRequest {
                revision: paused.revision,
                ..early_resume
            }),
            ControlReply::Completed
        );
        assert!(!control.lock().unwrap().1.admits(&stale_flight));
    });
    assert_eq!(
        dispatcher.last_audit,
        Some(Audit::rules("superseded").completed(true))
    );
}
