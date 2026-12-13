use cyberspine_cognition::wake_gate::{
    Activity, CoalescedCount, CoarseContext, CoarseDecision, Connectivity, Power, SessionLock,
    WakeExplanation, WakeReason,
};
use cyberspine_cognition::*;
use cyberspine_core::{Availability, ContextSnapshot, Fact, Hypothesis, PrivacyLevel};
use std::time::Duration;

fn snapshot(value: &str) -> ContextSnapshot {
    let fact = Fact {
        id: "load".into(),
        source: "test".into(),
        kind: "load".into(),
        observed_at_ms: 0,
        valid_until_ms: None,
        privacy: PrivacyLevel::Internal,
        availability: Availability::Observed,
        dedupe_key: None,
        payload: value.into(),
    };
    let mut other = fact.clone();
    other.id = "other".into();
    other.kind = "session".into();
    other.payload = "active".into();
    ContextSnapshot {
        generated_at_ms: 0,
        valid_until_ms: 1000,
        facts: vec![fact, other],
        hypotheses: vec![],
        suppressed_fact_count: 0,
    }
}

fn output() -> LocalMindOutput {
    LocalMindOutput {
        summary: "Load changed".into(),
        hypotheses: vec![Hypothesis {
            id: "h".into(),
            statement: "Workload may be increasing".into(),
            evidence_fact_ids: vec!["load".into()],
            confidence_milli: 600,
            uncertainty: "Single sample".into(),
            created_at_ms: 0,
            valid_until_ms: None,
        }],
        escalation: Some(Escalation {
            question: "Review load trend?".into(),
            evidence_fact_ids: vec!["load".into()],
            confidence_milli: 700,
        }),
        intent: Intent::NoActionAuthority,
    }
}

fn response() -> TopBrainResponse {
    TopBrainResponse {
        expires_at_ms: 300_000,
        claims: vec![Claim {
            availability: Availability::Observed,
            evidence_fact_ids: vec!["load".into()],
        }],
        recommendations: vec![],
        plan: "Review build configuration".into(),
        proposals: vec![LimbTask {
            objective: "Identify parallel build settings".into(),
            scope_id: "workspace-1".into(),
            allowed_tools: vec![Tool::FileReader],
            permissions: vec![Permission::ReadScopedFiles],
            timeout: Duration::from_secs(10),
            cancellation_id: "cancel-1".into(),
            intent: Intent::NoActionAuthority,
        }],
        intent: Intent::NoActionAuthority,
    }
}

struct Mind {
    reply: Result<LocalMindOutput, Error>,
    priors: Vec<Option<String>>,
}

impl LocalMind for Mind {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error> {
        assert_eq!(input.limits, Limits::default());
        self.priors.push(input.prior_summary.map(str::to_owned));
        self.reply.clone()
    }
}

struct Brain {
    reply: Result<TopBrainResponse, Error>,
    calls: usize,
}

impl TopBrain for Brain {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<TopBrainResponse, Error> {
        assert_eq!(request.evidence.len(), 1);
        assert_eq!(
            request.evidence[0].id,
            request.escalation.evidence_fact_ids[0]
        );
        self.calls += 1;
        self.reply.clone()
    }
}

fn setup() -> (CognitionLoop, Mind, Brain) {
    (
        CognitionLoop::new(Limits::default(), Duration::from_millis(10)),
        Mind {
            reply: Ok(output()),
            priors: vec![],
        },
        Brain {
            reply: Ok(response()),
            calls: 0,
        },
    )
}

#[test]
fn dismissal_suppresses_only_the_same_proposal_kind_until_expiry() {
    let mut state = CognitionLoop::new(Limits::default(), Duration::from_millis(10));
    let dismissed_at = 100;
    let expires_at = dismissed_at + 60_000;
    assert!(state.allows_proposal("open_workspace", dismissed_at));

    state.record_dismissal("open_workspace", dismissed_at);
    assert!(!state.allows_proposal("open_workspace", dismissed_at));
    assert!(state.allows_proposal("other_kind", dismissed_at));
    assert!(!state.allows_proposal("open_workspace", expires_at - 1));

    assert!(state.allows_proposal("open_workspace", expires_at));
    assert!(state.allows_proposal("open_workspace", expires_at + 1));

    state.record_dismissal("open_workspace", expires_at + 2);
    assert!(!state.allows_proposal("open_workspace", expires_at + 2));
}

#[test]
fn clock_rollback_clears_the_dismissal_without_reactivating_it_later() {
    let mut state = CognitionLoop::new(Limits::default(), Duration::from_millis(10));
    state.record_dismissal("open_workspace", 100);
    assert!(!state.allows_proposal("open_workspace", 120));

    assert!(state.allows_proposal("open_workspace", 110));
    assert!(state.allows_proposal("open_workspace", 120));
}

#[test]
fn public_coarse_decision_resolves_competing_constraints() {
    let unknown = CoarseContext::default();
    let locked_on_battery = CoarseContext {
        activity: Activity::Active,
        session_lock: SessionLock::Locked,
        connectivity: Connectivity::Online,
        power: Power::Battery,
    };
    let unlocked_on_battery = CoarseContext {
        session_lock: SessionLock::Unlocked,
        ..locked_on_battery
    };

    for (context, urgent, confidence, decision, code) in [
        (
            CoarseContext {
                connectivity: Connectivity::Offline,
                ..unknown
            },
            false,
            99,
            CoarseDecision::Defer,
            "offline_deferred",
        ),
        (
            locked_on_battery,
            false,
            99,
            CoarseDecision::Suppress,
            "locked_suppressed",
        ),
        (
            locked_on_battery,
            true,
            99,
            CoarseDecision::Suppress,
            "locked_suppressed",
        ),
        (
            locked_on_battery,
            true,
            1_000,
            CoarseDecision::Suppress,
            "locked_suppressed",
        ),
        (
            CoarseContext {
                connectivity: Connectivity::Offline,
                ..locked_on_battery
            },
            true,
            1_000,
            CoarseDecision::Suppress,
            "locked_suppressed",
        ),
        (
            CoarseContext {
                activity: Activity::Locked,
                ..unlocked_on_battery
            },
            true,
            1_000,
            CoarseDecision::Suppress,
            "locked_suppressed",
        ),
        (
            unlocked_on_battery,
            true,
            99,
            CoarseDecision::Suppress,
            "battery_threshold",
        ),
        (
            unlocked_on_battery,
            true,
            100,
            CoarseDecision::AllowEscalation,
            "coarse_context_clear",
        ),
        (
            CoarseContext {
                session_lock: SessionLock::Unknown,
                ..unlocked_on_battery
            },
            true,
            100,
            CoarseDecision::AllowEscalation,
            "session_lock_unknown",
        ),
    ] {
        let (actual, reason) = context.decide_escalation(urgent, confidence);
        assert_eq!((actual, reason.code()), (decision, code));
    }
}

#[test]
fn urgent_escalation_stays_local_while_locked_and_resumes_after_unlock() {
    let (mut state, mut mind, mut brain) = setup();
    let current = snapshot("high");
    let (step, explanation) = state
        .step_with_context(
            0,
            &current,
            &mut mind,
            &mut brain,
            CoarseContext {
                session_lock: SessionLock::Locked,
                ..CoarseContext::default()
            },
            true,
        )
        .unwrap();
    assert_eq!(step.outcome, Outcome::Suppressed);
    assert_eq!(explanation.unwrap().reason(), WakeReason::LockedSuppressed);
    assert_eq!(brain.calls, 0);
    assert_eq!(state.summary(), Some("Load changed"));

    let (step, explanation) = state
        .step_with_context(
            1,
            &current,
            &mut mind,
            &mut brain,
            CoarseContext {
                session_lock: SessionLock::Unlocked,
                ..CoarseContext::default()
            },
            true,
        )
        .unwrap();
    assert!(matches!(step.outcome, Outcome::Escalated(_)));
    assert_eq!(explanation, None);
    assert_eq!(brain.calls, 1);
}

#[test]
fn escalation_with_unknown_session_reports_the_missing_observation() {
    let (mut state, mut mind, mut brain) = setup();
    let (step, explanation) = state
        .step_with_context(
            0,
            &snapshot("high"),
            &mut mind,
            &mut brain,
            CoarseContext::default(),
            true,
        )
        .unwrap();
    assert!(matches!(step.outcome, Outcome::Escalated(_)));
    assert_eq!(brain.calls, 1);
    assert_eq!(
        explanation.unwrap().reason(),
        WakeReason::SessionLockUnknown
    );
}

#[test]
fn coarse_idle_buckets_gate_top_brain_calls() {
    let current = snapshot("high");
    let unlocked = CoarseContext {
        session_lock: SessionLock::Unlocked,
        connectivity: Connectivity::Online,
        power: Power::Ac,
        ..CoarseContext::default()
    };
    for (bucket, urgent, locked, expected_code) in [
        ("active", false, false, None),
        ("1-5m", false, false, None),
        ("5-30m", false, false, None),
        ("30m+", false, false, Some("long_idle_suppressed")),
        ("30m+", true, false, None),
        ("unknown", false, false, None),
        ("30m+", false, true, Some("locked_suppressed")),
        ("30m+", true, true, Some("locked_suppressed")),
        ("unknown", false, true, Some("locked_suppressed")),
    ] {
        let (mut state, mut mind, mut brain) = setup();
        let context = CoarseContext {
            activity: Activity::from_idle_bucket(bucket),
            ..unlocked
        };
        let context = if locked {
            CoarseContext {
                session_lock: SessionLock::Locked,
                ..context
            }
        } else {
            context
        };
        let (step, explanation) = state
            .step_with_context(0, &current, &mut mind, &mut brain, context, urgent)
            .unwrap();
        assert_eq!(
            explanation.map(|value| value.reason().code()),
            expected_code,
            "{bucket}, urgent={urgent}, locked={locked}"
        );
        if let Some(code) = expected_code {
            assert_eq!(step.outcome, Outcome::Suppressed);
            assert_eq!(brain.calls, 0);
            assert_eq!(
                explanation,
                Some(WakeExplanation::from_code(code, CoalescedCount::None))
            );
        } else {
            assert!(matches!(step.outcome, Outcome::Escalated(_)));
            assert_eq!(brain.calls, 1);
        }
    }
}

#[test]
fn unknown_idle_preserves_fallback_decisions_with_a_payload_free_reason() {
    let activity = Activity::from_idle_bucket("unknown");
    assert_eq!(activity, Activity::IdleBucketUnknown);
    assert_eq!(Activity::from_idle_bucket("unrecognized"), activity);
    let context = CoarseContext {
        activity,
        session_lock: SessionLock::Unlocked,
        power: Power::Battery,
        ..CoarseContext::default()
    };
    let offline = CoarseContext {
        connectivity: Connectivity::Offline,
        ..context
    };
    assert_eq!(
        context.decide_escalation(false, 99),
        (CoarseDecision::Suppress, WakeReason::IdleBucketUnknown)
    );
    assert_eq!(
        offline.decide_escalation(true, 1_000),
        (CoarseDecision::Defer, WakeReason::IdleBucketUnknown)
    );
    assert_eq!(
        context.decide_escalation(false, 100).0,
        CoarseDecision::AllowEscalation
    );

    let (mut state, mut mind, mut brain) = setup();
    state
        .step_with_context(0, &snapshot("high"), &mut mind, &mut brain, context, false)
        .unwrap();
    let (step, explanation) = state
        .step_with_context(1, &snapshot("low"), &mut mind, &mut brain, context, false)
        .unwrap();
    assert_eq!(step.outcome, Outcome::Suppressed);
    assert_eq!(brain.calls, 1);
    let reason = explanation.unwrap();
    assert_eq!(reason.reason().code(), "idle_bucket_unknown");
    assert_eq!(reason.coalesced_count(), CoalescedCount::None);
    assert!(reason.line().starts_with("[idle_bucket_unknown] "));
}

#[test]
fn offline_defers_planning_and_reconnection_rechecks_the_current_question() {
    let (mut state, mut mind, mut brain) = setup();
    brain.reply = Err(Error::ProviderUnavailable);
    let current = snapshot("high");
    let (step, explanation) = state
        .step_with_context(
            0,
            &current,
            &mut mind,
            &mut brain,
            CoarseContext {
                connectivity: Connectivity::Offline,
                ..CoarseContext::default()
            },
            true,
        )
        .unwrap();
    assert_eq!(step.outcome, Outcome::Suppressed);
    assert_eq!(explanation.unwrap().reason(), WakeReason::OfflineDeferred);
    assert_eq!(state.summary(), Some("Load changed"));
    assert_eq!(brain.calls, 0);

    assert_eq!(
        state.step_with_context(
            1,
            &current,
            &mut mind,
            &mut brain,
            CoarseContext {
                connectivity: Connectivity::Online,
                ..CoarseContext::default()
            },
            true,
        ),
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(brain.calls, 1);
    assert_eq!(mind.priors, [None, Some("Load changed".into())]);
}

#[test]
fn quiet_change_duplicate_cooldown_and_retry_at_expiry() {
    let (mut state, mut mind, mut brain) = setup();
    mind.reply = Ok(LocalMindOutput {
        summary: "Stable".into(),
        escalation: None,
        hypotheses: vec![],
        ..output()
    });
    let step = state
        .step(0, &snapshot("low"), &mut mind, &mut brain)
        .unwrap();
    assert_eq!(step.outcome, Outcome::Quiet);
    assert_eq!(brain.calls, 0);

    mind.reply = Ok(output());
    let step = state
        .step(1, &snapshot("high"), &mut mind, &mut brain)
        .unwrap();
    assert_eq!(mind.priors, [None, Some("Stable".into())]);
    assert_eq!(step.outcome, Outcome::Escalated(response()));
    assert_eq!(step.local.intent, Intent::NoActionAuthority);

    let mut repeat = snapshot("high");
    repeat.generated_at_ms = 2;
    repeat.facts[0].observed_at_ms = 2;
    repeat.facts[0].id = "fresh".into();
    let reply = mind.reply.as_mut().unwrap();
    reply.hypotheses[0].evidence_fact_ids = vec!["fresh".into()];
    reply.escalation.as_mut().unwrap().evidence_fact_ids = vec!["fresh".into()];
    assert_eq!(
        state
            .step(2, &repeat, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Quiet
    );

    mind.reply = Ok(LocalMindOutput {
        summary: "Peak".into(),
        ..output()
    });
    let peak = snapshot("peak");
    assert_eq!(
        state
            .step(10, &peak, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Suppressed
    );
    assert_eq!(brain.calls, 1);
    assert_eq!(state.summary(), Some("Peak"));
    assert_eq!(
        state
            .step(11, &peak, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Escalated(response())
    );
    assert_eq!(
        state
            .step(40, &peak, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Quiet
    );
    assert_eq!(brain.calls, 2);
}

#[test]
fn provider_failures_leave_summary_and_escalation_state_retryable() {
    let (mut state, mut mind, mut brain) = setup();
    state
        .step(0, &snapshot("high"), &mut mind, &mut brain)
        .unwrap();
    let mut next = snapshot("peak");
    next.valid_until_ms = 5000;
    mind.reply = Err(Error::ProviderUnavailable);
    assert_eq!(
        state.step(10, &next, &mut mind, &mut brain),
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(state.summary(), Some("Load changed"));
    mind.reply = Ok(LocalMindOutput {
        summary: "Peak".into(),
        ..output()
    });
    brain.reply = Err(Error::ProviderUnavailable);
    assert_eq!(
        state.step(1009, &next, &mut mind, &mut brain),
        Err(Error::Backoff)
    );
    assert_eq!(
        state.step(1010, &next, &mut mind, &mut brain),
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(state.summary(), Some("Load changed"));
    brain.reply = Ok(response());
    assert_eq!(
        state
            .step(2009, &next, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Suppressed
    );
    assert_eq!(brain.calls, 2);
    assert_eq!(
        state
            .step(2010, &next, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Escalated(response())
    );
}

#[test]
fn forged_snapshots_are_rejected_before_perception() {
    let (mut state, mut mind, mut brain) = setup();
    for privacy in [PrivacyLevel::Sensitive, PrivacyLevel::Restricted] {
        let mut input = snapshot("high");
        input.facts[1].privacy = privacy;
        assert_eq!(
            state.step(0, &input, &mut mind, &mut brain),
            Err(Error::Privacy)
        );
    }
    let mut input = snapshot("high");
    input.hypotheses = output().hypotheses;
    input.hypotheses[0].evidence_fact_ids.push("missing".into());
    assert_eq!(
        state.step(0, &input, &mut mind, &mut brain),
        Err(Error::InvalidEvidence)
    );
    input.hypotheses.clear();
    input.facts[1].id = "load".into();
    assert_eq!(
        state.step(0, &input, &mut mind, &mut brain),
        Err(Error::InvalidSnapshot)
    );
    assert_eq!(
        state.step(1000, &snapshot("high"), &mut mind, &mut brain),
        Err(Error::InvalidSnapshot)
    );
    assert!(mind.priors.is_empty());
    assert_eq!(brain.calls, 0);
}

#[test]
fn every_citation_is_required_and_local_limits_are_enforced() {
    let (mut state, mut mind, mut brain) = setup();
    let saved = state.clone();
    let mut reject = |reply, error| {
        state = saved.clone();
        mind.reply = Ok(reply);
        assert_eq!(
            state.step(0, &snapshot("high"), &mut mind, &mut brain),
            Err(error)
        );
    };
    for ids in [vec![], vec!["load".into(), "missing".into()]] {
        let mut local = output();
        local.hypotheses[0].evidence_fact_ids = ids.clone();
        reject(local, Error::InvalidEvidence);
        let mut local = output();
        local.escalation.as_mut().unwrap().evidence_fact_ids = ids;
        reject(local, Error::InvalidEvidence);
    }
    let mut local = output();
    local.escalation.as_mut().unwrap().confidence_milli = 1001;
    reject(local, Error::InvalidOutput);
    reject(
        LocalMindOutput {
            summary: "x".repeat(1025),
            ..output()
        },
        Error::LimitExceeded,
    );
    reject(
        LocalMindOutput {
            intent: Intent::DirectExecution,
            ..output()
        },
        Error::DirectExecution,
    );
    assert_eq!(brain.calls, 0);
    assert_eq!(state.summary(), None);
}

#[test]
fn rejects_execution_and_invalid_limb_bounds_before_committing_a_plan() {
    let (mut state, mut mind, mut brain) = setup();
    let saved = state.clone();
    let mut reject = |reply, error| {
        state = saved.clone();
        brain.reply = Ok(reply);
        assert_eq!(
            state.step(0, &snapshot("high"), &mut mind, &mut brain),
            Err(error)
        );
        assert_eq!(state.summary(), saved.summary());
    };
    reject(
        TopBrainResponse {
            intent: Intent::DirectExecution,
            ..response()
        },
        Error::DirectExecution,
    );
    let mut plan = response();
    plan.proposals[0].intent = Intent::DirectExecution;
    reject(plan, Error::DirectExecution);
    let mut plan = response();
    plan.proposals[0].objective = "   ".into();
    reject(plan, Error::InvalidTask);
    for timeout in [
        Duration::ZERO,
        LimbTask::MAX_TIMEOUT + Duration::from_millis(1),
        Duration::MAX,
    ] {
        let mut plan = response();
        plan.proposals[0].timeout = timeout;
        reject(plan, Error::InvalidTask);
    }
}

#[test]
fn quiet_with_the_same_cited_value_does_not_rearm_an_episode() {
    let (mut state, mut mind, mut brain) = setup();
    let peak = snapshot("peak");
    state.step(0, &peak, &mut mind, &mut brain).unwrap();

    let mut changed = peak.clone();
    changed.facts[1].payload = "idle".into();
    mind.reply = Ok(LocalMindOutput {
        escalation: None,
        ..output()
    });
    state.step(5, &changed, &mut mind, &mut brain).unwrap();

    mind.reply = Ok(output());
    assert_eq!(
        state
            .step(10, &peak, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Quiet
    );
    assert_eq!(brain.calls, 1);
}

#[test]
fn local_failures_double_to_one_minute_then_reset_on_valid_output() {
    let (mut state, mut mind, mut brain) = setup();
    let mut input = snapshot("high");
    input.valid_until_ms = 500_000;
    let mut now = 0;
    for (i, seconds) in [1, 2, 4, 8, 16, 32, 60, 60, 1].into_iter().enumerate() {
        if i == 8 {
            mind.reply = Ok(LocalMindOutput {
                escalation: None,
                ..output()
            });
            state.step(now, &input, &mut mind, &mut brain).unwrap();
            now += 1;
        }
        let error = match i {
            0 => {
                mind.reply = Ok(LocalMindOutput {
                    summary: String::new(),
                    ..output()
                });
                Error::InvalidOutput
            }
            1 => {
                let mut bad = output();
                bad.escalation.as_mut().unwrap().evidence_fact_ids = vec!["other-id".into()];
                mind.reply = Ok(bad);
                Error::InvalidEvidence
            }
            _ => {
                mind.reply = Err(Error::ProviderUnavailable);
                Error::ProviderUnavailable
            }
        };
        assert_eq!(state.step(now, &input, &mut mind, &mut brain), Err(error));
        let calls = mind.priors.len();
        for offset in [1, seconds * 1000 - 1] {
            assert_eq!(
                state.step(now + offset, &input, &mut mind, &mut brain),
                Err(Error::Backoff)
            );
        }
        assert_eq!(mind.priors.len(), calls);
        now += seconds * 1000;
    }
    mind.reply = Ok(output());
    state.step(now, &input, &mut mind, &mut brain).unwrap();
    assert_eq!(brain.calls, 1);
}

#[test]
fn brain_validation_backoff_survives_local_success_and_resets_after_a_plan() {
    let (mut state, mut mind, mut brain) = setup();
    let mut input = snapshot("high");
    input.valid_until_ms = 6000;
    let mut invalid = response();
    invalid.claims[0].evidence_fact_ids = vec!["other".into()];
    brain.reply = Ok(invalid);
    assert_eq!(
        state.step(0, &input, &mut mind, &mut brain),
        Err(Error::InvalidEvidence)
    );
    brain.reply = Ok(TopBrainResponse {
        expires_at_ms: 1000,
        ..response()
    });
    assert_eq!(
        state.step(1000, &input, &mut mind, &mut brain),
        Err(Error::ExpiredPlan)
    );
    brain.reply = Ok(response());
    for now in [1001, 2000, 2999] {
        assert_eq!(
            state
                .step(now, &input, &mut mind, &mut brain)
                .unwrap()
                .outcome,
            Outcome::Suppressed
        );
    }
    assert_eq!(brain.calls, 2);
    assert_eq!(mind.priors.len(), 5);
    state.step(3000, &input, &mut mind, &mut brain).unwrap();
    input.facts[0].payload = "peak".into();
    brain.reply = Err(Error::ProviderUnavailable);
    assert_eq!(
        state.step(3010, &input, &mut mind, &mut brain),
        Err(Error::ProviderUnavailable)
    );
    brain.reply = Ok(response());
    assert!(matches!(
        state
            .step(4010, &input, &mut mind, &mut brain)
            .unwrap()
            .outcome,
        Outcome::Escalated(_)
    ));
    assert_eq!(brain.calls, 5);
}

#[test]
fn jitter_and_replayed_quiet_samples_do_not_end_a_metric_episode() {
    let (mut state, mut mind, mut brain) = setup();
    for (now, observed, cpu, ask, due) in [
        (0, 0, 81, true, true),
        (10, 10, 79, false, false),
        (20, 20, 81, true, false),
        (30, 30, 82, true, false),
        (40, 40, 78, false, false),
        (50, 40, 78, false, false),
        (60, 60, 83, true, false),
        (70, 70, 20, false, false),
        (80, 80, 21, false, false),
        (90, 90, 81, true, true),
    ] {
        let mut input = snapshot("load");
        input.generated_at_ms = now;
        input.facts[0].observed_at_ms = observed;
        input.facts[0].kind = "cpu_percent".into();
        input.facts[0].payload = [(String::from("cpu_percent"), cpu)].into_iter().collect();
        let mut reply = output();
        if !ask {
            reply.escalation = None;
        }
        mind.reply = Ok(reply);
        let outcome = state
            .step(now, &input, &mut mind, &mut brain)
            .unwrap()
            .outcome;
        assert_eq!(matches!(outcome, Outcome::Escalated(_)), due, "tick {now}");
    }
    assert_eq!(brain.calls, 2);
}

#[test]
fn admission_refusals_do_not_delay_the_next_eligible_tick() {
    let (mut state, mut mind, mut brain) = setup();
    mind.reply = Err(Error::LimitExceeded);
    for now in [0, 1] {
        assert_eq!(
            state.step(now, &snapshot("high"), &mut mind, &mut brain),
            Err(Error::LimitExceeded)
        );
    }
    mind.reply = Ok(output());
    state
        .step(2, &snapshot("high"), &mut mind, &mut brain)
        .unwrap();
    assert_eq!(brain.calls, 1);
}
