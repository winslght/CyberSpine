use cyberspine_cognition::{
    Error as LoopError, Escalation, Intent, Limits, LocalMind, LocalMindInput, LocalMindOutput,
    TopBrainRequest,
};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use cyberspine_topbrain::*;
use serde_json::{Value, json};
use std::{cell::Cell, collections::VecDeque, rc::Rc};

struct Mind(Escalation);
impl LocalMind for Mind {
    fn perceive(&mut self, _: LocalMindInput<'_>) -> Result<LocalMindOutput, LoopError> {
        Ok(LocalMindOutput {
            summary: "local-summary".into(),
            hypotheses: vec![],
            escalation: Some(self.0.clone()),
            intent: Intent::NoActionAuthority,
        })
    }
}

fn fact() -> Fact {
    Fact {
        id: "local-id".into(),
        source: "local-source".into(),
        kind: "load".into(),
        observed_at_ms: 10,
        valid_until_ms: Some(500),
        privacy: PrivacyLevel::Internal,
        availability: Availability::TemporarilyUnavailable,
        dedupe_key: Some("local-key".into()),
        payload: json!("local-payload"),
    }
}
fn escalation() -> Escalation {
    Escalation {
        question: "Should we ask?".into(),
        confidence_milli: 700,
        evidence_fact_ids: vec!["local-id".into()],
    }
}
fn project<'a>(f: &'a Fact, e: &'a Escalation) -> Result<Projection<'a>, Error> {
    Projection::new(
        TopBrainRequest {
            requested_at_ms: 100,
            escalation: e,
            evidence: vec![f],
            limits: Limits::default(),
        },
        100,
    )
}
fn draft() -> Value {
    json!({"authority":"no_execution_authority","expires_at_ms":300,
    "claims":[{"availability":"temporarily_unavailable","evidence":[0]}],
    "proposals":[{"action":"ask_user","evidence":[0]}]})
}
fn envelope(api: Api, d: Value) -> Value {
    match api {
        Api::ChatCompletions => {
            json!({"extra":1,"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":d.to_string()}}]})
        }
        Api::Responses => {
            json!({"extra":1,"status":"completed","output":[{"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":d.to_string()}]}]})
        }
    }
}
fn parse(d: Value) -> Result<Plan, Error> {
    let api = Api::ChatCompletions;
    parse_response(
        api,
        envelope(api, d).to_string().as_bytes(),
        &project(&fact(), &escalation()).unwrap(),
        100,
    )
}

#[test]
fn reject_before_shaping_even_uncited_private_facts() {
    let f = fact();
    let e = escalation();
    for privacy in [PrivacyLevel::Sensitive, PrivacyLevel::Restricted] {
        let hidden = Fact {
            id: "other".into(),
            privacy,
            ..fact()
        };
        assert!(matches!(
            Projection::new(
                TopBrainRequest {
                    requested_at_ms: 100,
                    escalation: &e,
                    evidence: vec![&f, &hidden],
                    limits: Limits::default()
                },
                100
            ),
            Err(Error::Privacy)
        ));
        assert!(matches!(
            project(&Fact { privacy, ..fact() }, &e),
            Err(Error::Privacy)
        ));
    }
    assert!(matches!(
        project(
            &Fact {
                valid_until_ms: Some(100),
                ..fact()
            },
            &e
        ),
        Err(Error::StaleEvidence)
    ));
    assert!(matches!(
        project(
            &f,
            &Escalation {
                evidence_fact_ids: vec!["other".into()],
                ..escalation()
            }
        ),
        Err(Error::InvalidEvidence)
    ));
    assert!(matches!(
        project(
            &f,
            &Escalation {
                question: "a".repeat(1025),
                ..escalation()
            }
        ),
        Err(Error::InvalidInput)
    ));
}

#[test]
fn both_shapes_disclose_only_projection_and_accept_envelope_metadata() {
    let (f, e) = (fact(), escalation());
    let input = project(&f, &e).unwrap();
    for api in [Api::ChatCompletions, Api::Responses] {
        let body = shape_request(api, "test", &input, 100).unwrap();
        assert!(!body.to_string().contains("local-"));
        assert_eq!(body["store"], false);
        let data = match api {
            Api::ChatCompletions => &body["messages"][1]["content"],
            Api::Responses => &body["input"],
        };
        assert_eq!(
            serde_json::from_str::<Value>(data.as_str().unwrap()).unwrap(),
            json!({"question":"Should we ask?","confidence_milli":700,"max_proposals":3,"now_ms":100,"valid_until_ms":300100,
            "readings":[{"reference":0,"kind":"load","availability":"temporarily_unavailable"}]})
        );
        let bytes = envelope(api, draft()).to_string();
        let plan = parse_response(api, bytes.as_bytes(), &input, 100).unwrap();
        assert_eq!(plan.intent, cyberspine_cognition::Intent::NoActionAuthority);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.recommendations[0].action, Advice::AskUser);
        assert_eq!(plan.claims[0].evidence_fact_ids, ["local-id"]);
        assert_eq!(
            parse_response(api, bytes.as_bytes(), &input, 300),
            Err(Error::Expired)
        );
    }
}

#[test]
fn reject_invalid_plans_and_unsubstantiated_claims() {
    for path in ["", "/claims/0", "/proposals/0"] {
        let mut d = draft();
        d.pointer_mut(path).unwrap()["unexpected"] = Value::Null;
        assert_eq!(parse(d), Err(Error::InvalidPlan));
    }
    for key in ["authority", "expires_at_ms", "claims", "proposals"] {
        let mut d = draft();
        d.as_object_mut().unwrap().remove(key);
        assert_eq!(parse(d), Err(Error::InvalidPlan));
    }
    for (field, value) in [
        ("claims", json!([])),
        ("claims", json!(vec![draft()["claims"][0].clone(); 5])),
        ("proposals", json!(vec![draft()["proposals"][0].clone(); 4])),
        ("expires_at_ms", json!(300101)),
        ("expires_at_ms", json!("300")),
    ] {
        let mut d = draft();
        d[field] = value;
        assert_eq!(parse(d), Err(Error::InvalidPlan));
    }
    for key in ["claims", "proposals"] {
        for ids in [json!([]), json!([1]), json!([0, 0])] {
            let mut d = draft();
            d[key][0]["evidence"] = ids;
            assert_eq!(parse(d), Err(Error::InvalidEvidence));
        }
    }
    let mut d = draft();
    d["claims"][0]["availability"] = json!("observed");
    assert_eq!(parse(d), Err(Error::InvalidEvidence));
}
#[test]
fn reject_execution_and_incomplete_envelopes() {
    for action in [
        "shell",
        "credential_access",
        "collect_sensitive",
        "powershell",
        "open_workspace",
        "unknown",
    ] {
        let mut d = draft();
        d["proposals"][0]["action"] = json!(action);
        assert_eq!(parse(d), Err(Error::ForbiddenAction));
    }
    for path in ["/authority", "/proposals/0/action"] {
        let mut d = draft();
        *d.pointer_mut(path).unwrap() = json!("execute");
        assert_eq!(parse(d), Err(Error::ForbiddenAction));
    }
    let mut d = draft();
    d["proposals"][0]["command"] = json!("shell");
    assert_eq!(parse(d), Err(Error::ForbiddenAction));
    let (f, e) = (fact(), escalation());
    let input = project(&f, &e).unwrap();
    let decode = |api, v: Value| parse_response(api, v.to_string().as_bytes(), &input, 100);
    let mut c = envelope(Api::ChatCompletions, draft());
    c["choices"][0]["message"]["tool_calls"] = json!([{}]);
    assert_eq!(decode(Api::ChatCompletions, c), Err(Error::ForbiddenAction));
    let mut r = envelope(Api::Responses, draft());
    r["status"] = json!("incomplete");
    assert_eq!(
        decode(Api::Responses, r.clone()),
        Err(Error::InvalidEnvelope)
    );
    r["status"] = json!("completed");
    r["output"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"function_call"}));
    assert_eq!(decode(Api::Responses, r), Err(Error::ForbiddenAction));
    assert_eq!(
        parse_response(Api::Responses, &[0; 32769], &input, 100),
        Err(Error::TooLarge)
    );
}

#[derive(Clone, Default)]
struct FakeClock(Rc<Cell<u64>>);
impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        100 + self.elapsed_ms() as i64
    }
    fn elapsed_ms(&self) -> u64 {
        self.0.get()
    }
}
struct Fake {
    clock: FakeClock,
    responses: VecDeque<Result<Vec<u8>, TransportError>>,
    budgets: Vec<u64>,
    cancel_in_flight: bool,
    body: Vec<u8>,
    id: ProviderId,
    origin: Origin,
    changed_origin: Option<Origin>,
    redirect: bool,
}
impl Transport for Fake {
    fn route(&self) -> Route<'_> {
        Route::Direct(self.id, &self.origin)
    }
    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
        if let Some(origin) = self.changed_origin.take() {
            self.origin = origin;
        }
        let route = if self.redirect {
            Route::Redirect
        } else {
            Route::Direct(self.id, &self.origin)
        };
        dispatch.deliver(route, |api, payload, remaining_ms, cancel| {
            assert_eq!(api, Api::Responses);
            let body: Value = serde_json::from_slice(payload).unwrap();
            assert!(body["input"].is_string());
            self.body.extend_from_slice(payload);
            self.budgets.push(remaining_ms);
            self.clock.0.set(self.clock.elapsed_ms() + 10);
            if self.cancel_in_flight {
                cancel.cancel()
            }
            self.responses.pop_front().unwrap()
        })
    }
}
fn origin() -> Origin {
    Origin::new(Scheme::Https, "provider.test", 443).unwrap()
}
fn adapter(responses: Vec<Result<Vec<u8>, TransportError>>) -> Adapter<Fake, FakeClock> {
    let clock = FakeClock::default();
    Adapter {
        recipient: ProviderId(1),
        origin: origin(),
        api: Api::Responses,
        model: "test".into(),
        transport: Fake {
            clock: clock.clone(),
            responses: responses.into(),
            budgets: vec![],
            cancel_in_flight: false,
            body: vec![],
            id: ProviderId(1),
            origin: origin(),
            changed_origin: None,
            redirect: false,
        },
        clock,
        cancel: Cancellation::default(),
        timeout: TimeoutMs(50),
    }
}
fn success() -> Result<Vec<u8>, TransportError> {
    Ok(envelope(Api::Responses, draft()).to_string().into_bytes())
}
macro_rules! gated {
    ($a:expr) => {
        GatedProvider {
            provider: $a,
            sensitive: &cyberspine_disclosure::TaintSet::default(),
            approve: &mut |_| true,
            audit: &mut |_| {},
            on_block: &mut |_| {},
        }
    };
}

fn request<'a>(f: &'a Fact, e: &'a Escalation) -> TopBrainRequest<'a> {
    TopBrainRequest {
        requested_at_ms: 100,
        escalation: e,
        evidence: vec![f],
        limits: Limits::default(),
    }
}

fn run(a: &mut Adapter<Fake, FakeClock>) -> Result<Plan, LoopError> {
    cyberspine_cognition::TopBrain::plan(&mut gated!(a), request(&fact(), &escalation()))
}

#[test]
fn same_api_different_recipient_never_invokes_sink() {
    let mut a = adapter(vec![]);
    a.transport.id = ProviderId(2);
    assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
    assert!(a.transport.budgets.is_empty());
}

#[test]
fn approved_wire_bytes_reach_exactly_one_send() {
    use cyberspine_cognition::TopBrain;
    let mut a = adapter(vec![success()]);
    let mut reviews = vec![];
    let mut approve = |review: &Review<'_>| {
        assert!(review.origin == &origin());
        reviews.push(review.payload.to_vec());
        true
    };
    let mut g = gated!(&mut a);
    g.approve = &mut approve;
    g.plan(request(&fact(), &escalation())).unwrap();
    assert_eq!(a.transport.budgets, [50]);
    assert_eq!(reviews, [a.transport.body]);
}

#[test]
fn origin_requires_separate_host_and_effective_port() {
    assert!(Origin::new(Scheme::Https, "Provider.TEST", 443).unwrap() == origin());
    for host in [
        "",
        "a..test",
        "user@provider.test",
        "provider.test:443",
        "provider.test/path",
        "provider.test.",
    ] {
        assert!(Origin::new(Scheme::Https, host, 443).is_err());
    }
    assert!(Origin::new(Scheme::Https, "provider.test", 0).is_err());
}

#[test]
fn changed_route_or_redirect_at_write_releases_no_bytes() {
    for change in [
        Some(Origin::new(Scheme::Http, "provider.test", 443).unwrap()),
        Some(Origin::new(Scheme::Https, "other.test", 443).unwrap()),
        Some(Origin::new(Scheme::Https, "provider.test", 8443).unwrap()),
        None,
    ] {
        let mut a = adapter(vec![]);
        a.transport.redirect = change.is_none();
        a.transport.changed_origin = change;
        assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
        assert!(a.transport.body.is_empty());
        assert!(a.transport.budgets.is_empty());
    }
}

#[test]
fn retry_requires_fresh_review_and_audit_contains_only_outcome_and_tick() {
    use cyberspine_cognition::TopBrain;
    let mut a = adapter(vec![Err(TransportError::Transient), success()]);
    let mut e = escalation();
    e.question = "Synthetic payload canary?".into();
    let mut events = vec![];
    let mut reviews = 0;
    let mut approve = |_: &Review<'_>| {
        reviews += 1;
        reviews != 2
    };
    let mut audit = |event| events.push(event);
    let mut g = gated!(&mut a);
    g.approve = &mut approve;
    g.audit = &mut audit;
    assert_eq!(
        g.plan(request(&fact(), &e)),
        Err(LoopError::ProviderUnavailable)
    );
    assert_eq!(g.plan(request(&fact(), &e)), Err(LoopError::Privacy));
    g.plan(request(&fact(), &e)).unwrap();
    assert_eq!(reviews, 3);
    assert_eq!(a.transport.budgets, [50, 50]);
    assert!(
        std::str::from_utf8(&a.transport.body)
            .unwrap()
            .contains("Synthetic payload canary")
    );
    assert_eq!(
        events,
        [
            DispatchAudit::Failed(100),
            DispatchAudit::ResponseReceived(100)
        ]
    );
    assert!(!format!("{events:?}").contains("canary"));
}

#[test]
fn no_retry_even_on_transient_failure() {
    for err in [TransportError::Transient, TransportError::Offline] {
        let mut a = adapter(vec![Err(err), success()]);
        assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
        assert_eq!(a.transport.budgets, [50]);
    }
    assert_eq!(
        run(&mut adapter(vec![Ok(vec![])])),
        Err(LoopError::InvalidOutput)
    );
}

#[test]
fn cancellation_and_invalid_budgets_fail_closed() {
    let mut a = adapter(vec![]);
    a.timeout = TimeoutMs(0);
    assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
    a.timeout = TimeoutMs(5);
    a.cancel.cancel();
    assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
    assert!(a.transport.budgets.is_empty());
    let mut a = adapter(vec![success()]);
    a.transport.cancel_in_flight = true;
    assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
    assert_eq!(a.transport.budgets, [50]);
    let mut a = adapter(vec![success()]);
    a.timeout = TimeoutMs(5);
    assert_eq!(run(&mut a), Err(LoopError::ProviderUnavailable));
}

#[test]
fn deny_cancel_timeout_or_expiry_during_review_never_calls_sink() {
    use cyberspine_cognition::TopBrain;
    for mode in ["deny", "cancel", "timeout", "expire"] {
        let mut a = adapter(vec![]);
        a.timeout = TimeoutMs(1000);
        let clock = a.clock.clone();
        let cancel = a.cancel.clone();
        let mut reviewed = false;
        let mut approve = |r: &Review<'_>| {
            reviewed = true;
            assert!(r.provider == ProviderId(1));
            assert_eq!(r.expires_at_ms, 500);
            match mode {
                "cancel" => cancel.cancel(),
                "timeout" => clock.0.set(1000),
                "expire" => clock.0.set(400),
                _ => return false,
            }
            true
        };
        let mut g = gated!(&mut a);
        g.approve = &mut approve;
        let result = g.plan(request(&fact(), &escalation()));
        assert_eq!(
            result,
            Err(match mode {
                "deny" => LoopError::Privacy,
                "expire" => LoopError::ExpiredPlan,
                _ => LoopError::ProviderUnavailable,
            })
        );
        assert!(reviewed);
        assert!(a.transport.budgets.is_empty());
    }
}

#[test]
fn instruction_fields_cannot_hide_in_otherwise_valid_objects() {
    for path in ["", "/claims/0", "/proposals/0"] {
        for field in [
            "shell",
            "function_call",
            "instructions",
            "sensitive_collection",
            "credential_access",
        ] {
            let mut d = draft();
            d.pointer_mut(path).unwrap()[field] = json!({"enabled":true});
            assert_eq!(parse(d), Err(Error::ForbiddenAction));
        }
    }
}

#[test]
fn fact_lifetime_caps_send_budget_and_proposal_count_respects_caller() {
    let (mut f, e) = (fact(), escalation());
    f.valid_until_ms = Some(107);
    let mut a = adapter(vec![success()]);
    assert!(cyberspine_cognition::TopBrain::plan(&mut gated!(&mut a), request(&f, &e)).is_ok());
    assert_eq!(a.transport.budgets, [7]);
    let input = Projection::new(
        TopBrainRequest {
            requested_at_ms: 100,
            escalation: &e,
            evidence: vec![&f],
            limits: Limits {
                max_tasks: 0,
                ..Limits::default()
            },
        },
        100,
    )
    .unwrap();
    let mut d = draft();
    d["expires_at_ms"] = json!(106);
    let decode = |v: Value| {
        parse_response(
            Api::Responses,
            envelope(Api::Responses, v).to_string().as_bytes(),
            &input,
            100,
        )
    };
    assert_eq!(decode(d.clone()), Err(Error::InvalidPlan));
    d["proposals"] = json!([]);
    assert!(decode(d).is_ok());
}

#[test]
fn loop_accepts_historical_citations_but_rejects_expired_advice_at_arrival() {
    use cyberspine_cognition::{CognitionLoop, Outcome};
    use cyberspine_core::ContextSnapshot;
    use std::time::Duration;

    let input = ContextSnapshot {
        generated_at_ms: 100,
        valid_until_ms: 107,
        facts: vec![Fact {
            valid_until_ms: Some(107),
            ..fact()
        }],
        hypotheses: vec![],
        suppressed_fact_count: 0,
    };
    let mut state = CognitionLoop::new(Limits::default(), Duration::ZERO);
    let mut brain = adapter(vec![success()]);
    let step = state
        .step(
            100,
            &input,
            &mut Mind(escalation()),
            &mut gated!(&mut brain),
        )
        .unwrap();
    assert_eq!(brain.clock.now_ms(), 110);
    let Outcome::Escalated(plan) = step.outcome else {
        panic!("expected historical advice")
    };
    assert_eq!(plan.expires_at_ms, 300);
    assert_eq!(plan.claims[0].evidence_fact_ids, ["local-id"]);
    assert_eq!(plan.recommendations[0].evidence_fact_ids, ["local-id"]);
    assert!(plan.proposals.is_empty());

    let mut late = draft();
    late["expires_at_ms"] = json!(110);
    let mut brain = adapter(vec![Ok(envelope(Api::Responses, late)
        .to_string()
        .into_bytes())]);
    let mut state = CognitionLoop::new(Limits::default(), Duration::ZERO);
    assert_eq!(
        state.step(
            100,
            &input,
            &mut Mind(escalation()),
            &mut gated!(&mut brain)
        ),
        Err(LoopError::ExpiredPlan)
    );
    assert_eq!(state.summary(), None);
}

#[test]
fn blocked_fields_never_reach_transport() {
    use cyberspine_cognition::{Error as ModelError, TopBrain};
    use cyberspine_disclosure::TaintSet;
    for (question, kind, model) in [
        ("Check sk-testfixture?", "power", "test"),
        ("Check power?", "Power", "test"),
        ("Check power?", "power", "Bearer fixture"),
        ("Check violet?", "power", "test"),
        ("Check power?", "violet.load", "test"),
        ("Check power?", "power", "violet"),
    ] {
        let mut provider = adapter(vec![]);
        provider.model = model.into();
        let f = Fact {
            kind: kind.into(),
            ..fact()
        };
        let e = Escalation {
            question: question.into(),
            ..escalation()
        };
        let result = TaintSet::new(vec!["violet".into()]).during_plan(|| {
            TopBrain::plan(
                &mut gated!(&mut provider),
                TopBrainRequest {
                    requested_at_ms: 100,
                    escalation: &e,
                    evidence: vec![&f],
                    limits: Limits::default(),
                },
            )
        });
        assert_eq!(result, Err(ModelError::Privacy));
        assert!(provider.transport.budgets.is_empty());
    }
}

#[test]
fn plain_state_questions_reach_transport_unchanged() {
    for question in ["Is the battery charging?", "电脑现在使用电池供电吗？"] {
        let (f, e) = (
            fact(),
            Escalation {
                question: question.into(),
                ..escalation()
            },
        );
        let input = project(&f, &e).unwrap();
        let mut provider = adapter(vec![success()]);
        assert!(
            cyberspine_cognition::TopBrain::plan(&mut gated!(&mut provider), request(&f, &e))
                .is_ok()
        );
        assert_eq!(provider.transport.budgets, [50]);
        let body = shape_request(Api::Responses, "test", &input, 100).unwrap();
        assert!(body["input"].as_str().unwrap().contains(question));
    }
}

#[test]
fn projection_cannot_outlive_its_disclosure_scope_for_sending() {
    let (f, e) = (fact(), escalation());
    let set = cyberspine_disclosure::TaintSet::new(vec!["violet".into()]);
    let input = set.during_plan(|| project(&f, &e).unwrap());
    assert_eq!(
        shape_request(Api::Responses, "violet", &input, 100),
        Err(Error::DisclosureBlocked)
    );
    set.during_plan(|| assert!(shape_request(Api::Responses, "test", &input, 100).is_ok()));
}

mod escalation {
    use super::*;
    use cyberspine_cognition::{CognitionLoop, Outcome, Step};
    use cyberspine_core::ContextSnapshot;
    use cyberspine_disclosure::TaintSet;
    use std::time::Duration;

    struct Replay {
        state: CognitionLoop,
        snapshot: ContextSnapshot,
        mind: Mind,
        provider: Adapter<Fake, FakeClock>,
        blocked: Vec<i64>,
    }

    impl Replay {
        fn new() -> Self {
            Self {
                state: CognitionLoop::new(Limits::default(), Duration::ZERO),
                snapshot: ContextSnapshot {
                    generated_at_ms: 100,
                    valid_until_ms: 5000,
                    facts: vec![Fact {
                        valid_until_ms: Some(5000),
                        ..fact()
                    }],
                    hypotheses: vec![],
                    suppressed_fact_count: 0,
                },
                mind: Mind(escalation()),
                provider: adapter(vec![success()]),
                blocked: vec![],
            }
        }

        fn tick(&mut self, now: i64) -> Result<Step, LoopError> {
            let clock = self.provider.clock.clone();
            clock.0.set(clock.elapsed_ms().max((now - 100) as u64));
            self.state.step(
                now,
                &self.snapshot,
                &mut self.mind,
                &mut GatedProvider {
                    provider: &mut self.provider,
                    approve: &mut |_| true,
                    sensitive: &TaintSet::new(vec!["violet".into()]),
                    audit: &mut |_| {},
                    on_block: &mut |at| self.blocked.push(at),
                },
            )
        }
    }

    #[test]
    fn one_minimal_projection_per_episode() {
        let mut replay = Replay::new();
        replay.snapshot.facts.push(Fact {
            id: "other".into(),
            kind: "uncited".into(),
            ..fact()
        });
        let Outcome::Escalated(plan) = replay.tick(100).unwrap().outcome else {
            panic!("expected advice");
        };
        assert_eq!(plan.claims[0].evidence_fact_ids, ["local-id"]);
        assert_eq!(replay.tick(101).unwrap().outcome, Outcome::Quiet);
        assert!(replay.blocked.is_empty());
        assert_eq!(replay.provider.transport.budgets.len(), 1);
        let body: Value = serde_json::from_slice(&replay.provider.transport.body).unwrap();
        assert!(!body.to_string().contains("local-"));
        assert_eq!(
            serde_json::from_str::<Value>(body["input"].as_str().unwrap()).unwrap(),
            json!({"question":"Should we ask?","confidence_milli":700,"max_proposals":3,
                   "now_ms":100,"valid_until_ms":300100,
                   "readings":[{"reference":0,"kind":"load","availability":"temporarily_unavailable"}]})
        );
    }

    #[test]
    fn denial_records_only_tick_time_before_provider() {
        for (question, kind) in [("Check violet?", "load"), ("Check?", "violet.load")] {
            let mut replay = Replay::new();
            replay.mind.0.question = question.into();
            replay.snapshot.facts[0].kind = kind.into();
            assert_eq!(replay.tick(100), Err(LoopError::Privacy));
            assert_eq!(replay.blocked, [100]);
            assert_eq!(replay.provider.transport.budgets.len(), 0);
            assert_eq!(replay.state.summary(), None);
        }
    }

    #[test]
    fn private_or_expired_snapshot_never_reaches_provider() {
        for privacy in [PrivacyLevel::Sensitive, PrivacyLevel::Restricted] {
            let mut replay = Replay::new();
            replay.snapshot.facts[0].privacy = privacy;
            assert_eq!(replay.tick(100), Err(LoopError::Privacy));
            assert_eq!(replay.provider.transport.budgets.len(), 0);
        }
        let mut replay = Replay::new();
        replay.snapshot.facts[0].valid_until_ms = Some(100);
        assert_eq!(replay.tick(101), Err(LoopError::InvalidSnapshot));
        assert_eq!(replay.provider.transport.budgets.len(), 0);
    }

    #[test]
    fn evidence_expiring_between_tick_and_projection_is_rejected() {
        let mut replay = Replay::new();
        replay.snapshot.facts[0].valid_until_ms = Some(105);
        replay.provider.clock.0.set(5);
        assert_eq!(replay.tick(100), Err(LoopError::InvalidEvidence));
        assert_eq!(replay.provider.transport.budgets.len(), 0);
    }

    #[test]
    fn provider_outage_uses_loop_backoff() {
        let mut replay = Replay::new();
        replay.provider.transport.responses =
            [Err(TransportError::Offline), Err(TransportError::Offline)].into();
        for (attempt, next) in [(100, 1100), (1100, 3100)] {
            assert_eq!(replay.tick(attempt), Err(LoopError::ProviderUnavailable));
            for now in [attempt + 1, next - 1] {
                assert_eq!(replay.tick(now).unwrap().outcome, Outcome::Suppressed);
            }
        }
        assert_eq!(replay.provider.transport.budgets.len(), 2);
        assert!(replay.blocked.is_empty());
    }
}
