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
    let saved = state.clone();
    let next = snapshot("peak");
    mind.reply = Err(Error::ProviderUnavailable);
    assert_eq!(
        state.step(10, &next, &mut mind, &mut brain),
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(state, saved);
    mind.reply = Ok(LocalMindOutput {
        summary: "Peak".into(),
        ..output()
    });
    brain.reply = Err(Error::ProviderUnavailable);
    assert_eq!(
        state.step(10, &next, &mut mind, &mut brain),
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(state, saved);
    brain.reply = Ok(response());
    assert_eq!(
        state
            .step(10, &next, &mut mind, &mut brain)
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
    let mut reject = |reply, error| {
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
        brain.reply = Ok(reply);
        assert_eq!(
            state.step(0, &snapshot("high"), &mut mind, &mut brain),
            Err(error)
        );
        assert_eq!(state, saved);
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
