use super::*;
use cyberspine_cognition::Limits;
use cyberspine_core::{ContextSnapshot, Fact};
use std::sync::atomic::{AtomicUsize, Ordering};

fn event(now: i64) -> ContextSnapshot {
    ContextSnapshot {
        generated_at_ms: now,
        valid_until_ms: now + 1,
        facts: vec![Fact {
            id: "sample".into(),
            source: "synthetic".into(),
            kind: "load".into(),
            observed_at_ms: now,
            valid_until_ms: Some(now + 1),
            privacy: PrivacyLevel::Internal,
            availability: Availability::Observed,
            dedupe_key: None,
            payload: "peak".into(),
        }],
        hypotheses: vec![],
        suppressed_fact_count: 0,
    }
}

fn tick(h: &mut Harness, snapshot: &ContextSnapshot) -> Result<LocalMindOutput, Error> {
    h.perceive(LocalMindInput {
        snapshot,
        prior_summary: None,
        limits: Limits::default(),
    })
}

fn assert_audit(h: &Harness, expected: &str) {
    assert_eq!(h.last_wake_audit().unwrap().to_string(), expected);
}

#[test]
fn strict_response() {
    for data in [
        "{}",
        "null",
        "invalid",
        r#"["low","quiet"]"#,
        r#"{"assessment":"low","decision":{"quiet":null}}"#,
        r#"{"assessment":"low","decision":"quiet","tool_calls":[]}"#,
        r#"{"assessment":"low","decision":"quiet","decision":"escalate"}"#,
        r#"{"assessment":"low","decision":"execute"}"#,
        r#"{"assessment":"low","decision":"quiet"} {}"#,
        r#"{"assessment":"arbitrary text","decision":"quiet"}"#,
    ] {
        assert_eq!(Response::decode(data.as_bytes()), Err(Error::InvalidOutput));
    }
    let mut padded = br#"{"assessment":"high","decision":"quiet"}"#.to_vec();
    padded.resize(MAX_OUTPUT, b' ');
    assert!(Response::decode(&padded).is_ok());
    padded.push(b' ');
    assert_eq!(Response::decode(&padded), Err(Error::LimitExceeded));
}

struct Spy(Arc<AtomicUsize>);
impl Provider for Spy {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Fake.infer(request, deadline)
    }
}

#[test]
fn restricted_mixed_empty_and_unknown_never_reach_provider() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(
        Spy(calls.clone()),
        Config {
            quiet_hours: None,
            ..Config::default()
        },
    );
    let mut snapshot = event(0);
    snapshot.facts[0].privacy = PrivacyLevel::Restricted;
    assert_eq!(tick(&mut h, &snapshot), Err(Error::Privacy));
    assert_audit(
        &h,
        "source=no-model-unknown decision=unknown latency=unknown reason=privacy-blocked",
    );
    snapshot.facts.insert(0, event(0).facts.remove(0));
    assert_eq!(tick(&mut h, &snapshot), Err(Error::Privacy));
    snapshot.facts.pop();
    snapshot.facts[0].payload = "private text".into();
    assert_eq!(tick(&mut h, &snapshot), Err(Error::InvalidSnapshot));
    assert_audit(
        &h,
        "source=no-model-unknown decision=unknown latency=unknown reason=input-rejected",
    );
    snapshot.facts.clear();
    assert_eq!(tick(&mut h, &snapshot), Err(Error::InvalidSnapshot));
    let mut legacy = Harness::new_legacy(Spy(calls.clone()), Config::default());
    let mut public = event(12 * 3_600_000);
    public.facts[0].privacy = PrivacyLevel::Public;
    assert!(tick(&mut h, &public).unwrap().escalation.is_some());
    assert_eq!(tick(&mut legacy, &public), Err(Error::Privacy));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn rule_decisions_bypass_provider_and_keep_wake_gates() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(
        Spy(calls.clone()),
        Config {
            max_inferences: 0,
            ..Config::default()
        },
    );
    let dawn = 7 * 3_600_000;
    assert_eq!(h.last_wake_audit(), None);
    assert_eq!(tick(&mut h, &event(dawn - 1)), Err(Error::LimitExceeded));
    assert_audit(
        &h,
        "source=no-model-unknown decision=unknown latency=unknown reason=quiet-hours",
    );
    let mut high = event(dawn);
    high.facts[0].payload = "high".into();
    assert!(tick(&mut h, &high).unwrap().escalation.is_none());
    assert_audit(
        &h,
        "source=rules-only decision=quiet latency=unknown reason=below-wake-threshold",
    );
    let mut next = event(dawn + 1);
    next.facts[0].payload = "high".into();
    let sustained = h
        .perceive(LocalMindInput {
            snapshot: &next,
            prior_summary: Some("high"),
            limits: Limits::default(),
        })
        .unwrap();
    assert!(sustained.escalation.is_some());
    assert_audit(
        &h,
        "source=rules-only decision=escalate latency=unknown reason=sustained-load",
    );
    assert!(tick(&mut h, &event(dawn + 2)).unwrap().escalation.is_none());
    assert_audit(
        &h,
        "source=rules-only decision=quiet latency=unknown reason=noise-budget",
    );
    assert!(
        tick(&mut h, &event(dawn + 60_001))
            .unwrap()
            .escalation
            .is_some()
    );
    assert_audit(
        &h,
        "source=rules-only decision=escalate latency=unknown reason=peak-load",
    );
    assert_eq!(
        tick(&mut h, &event(dawn + 60_001)),
        Err(Error::LimitExceeded)
    );
    assert_audit(
        &h,
        "source=no-model-unknown decision=unknown latency=unknown reason=non-increasing-time",
    );
    assert_eq!(h.usage().noise_suppressed, 1);
    assert_eq!(h.usage().decided_by_rule, 4);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn residue_accepts_only_exact_bytes_and_invalid_falls_quiet() {
    assert_eq!(decode_residue(b"Q"), Ok(Decision::Quiet));
    assert_eq!(decode_residue(b"E"), Ok(Decision::Escalate));
    struct Answer<'a>(&'a [u8], u32);
    impl Provider for Answer<'static> {
        fn infer(&self, _: Request, _: Instant) -> Result<Inference, Error> {
            Ok(Inference {
                response: decode_residue(self.0).map(|decision| Response {
                    assessment: Situation::Peak,
                    decision,
                }),
                prompt_tokens: 24,
                generated_tokens: self.1,
            })
        }
    }
    let request = Request {
        current: Situation::High,
        prior: None,
        availability: Availability::Observed,
        privacy: PrivacyLevel::Internal,
    };
    for (bytes, tokens, expected) in [
        (b"E".as_slice(), MAX_RESIDUE_TOKENS, Decision::Escalate),
        (b"E", MAX_RESIDUE_TOKENS + 1, Decision::Quiet),
        (b"", 1, Decision::Quiet),
        (b"E\n", 1, Decision::Quiet),
        (b" Q", 1, Decision::Quiet),
        (b"e", 1, Decision::Quiet),
        (b"Wake now", 1, Decision::Quiet),
        (br#""E""#, 1, Decision::Quiet),
        (br#"{"decision":"escalate"}"#, 1, Decision::Quiet),
        (&[b'E'; MAX_OUTPUT + 1], 1, Decision::Quiet),
    ] {
        let mut h = Harness::new(Answer(bytes, tokens), Config::default());
        let response = h.infer(request).unwrap();
        assert_eq!(response.assessment, Situation::High);
        assert_eq!(response.decision, expected);
        let audit = if expected == Decision::Quiet {
            "source=no-model-unknown decision=quiet latency=unknown reason=invalid-output-fallback"
        } else {
            "source=no-model-unknown decision=unknown latency=unknown reason=model-unverified"
        };
        assert_audit(&h, audit);
        assert_eq!(h.usage().invalid, u64::from(expected == Decision::Quiet));
        assert_eq!(
            h.usage().tokens_exceeded,
            u64::from(tokens > MAX_RESIDUE_TOKENS)
        );
        assert_eq!(h.usage().generated_tokens, u64::from(tokens));
    }
}

#[test]
fn rolling_caps_and_quiet_hours_precede_inference() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new_legacy(
        Spy(calls.clone()),
        Config {
            max_inferences: 2,
            ..Config::default()
        },
    );
    let dawn = 7 * 3_600_000;
    assert_eq!(tick(&mut h, &event(dawn - 1)), Err(Error::LimitExceeded));
    assert_eq!(h.usage().attempts, 0);
    assert!(!h.usage().budget_exceeded);
    assert!(tick(&mut h, &event(dawn)).unwrap().escalation.is_some());
    assert_eq!(tick(&mut h, &event(dawn)), Err(Error::LimitExceeded));
    assert!(tick(&mut h, &event(dawn + 1)).unwrap().escalation.is_none());
    assert_eq!(
        tick(&mut h, &event(dawn + 59_999)),
        Err(Error::LimitExceeded)
    );
    assert!(
        tick(&mut h, &event(dawn + 60_000))
            .unwrap()
            .escalation
            .is_some()
    );
    assert_eq!(
        tick(&mut h, &event(22 * 3_600_000)),
        Err(Error::LimitExceeded)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(h.usage().attempts, 3);
    assert_eq!(h.usage().admission_denied, 4);
    assert_eq!(h.usage().noise_suppressed, 1);
    assert!(h.usage().budget_exceeded);
}

struct Slow;
impl Provider for Slow {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        std::thread::sleep(Duration::from_secs(2));
        Fake.infer(request, deadline)
    }
}

#[test]
fn timeout_does_not_wait_for_provider_or_queue_retries() {
    let mut h = Harness::new_legacy(
        Slow,
        Config {
            timeout: Duration::from_millis(50),
            quiet_hours: None,
            ..Config::default()
        },
    );
    let start = Instant::now();
    assert_eq!(tick(&mut h, &event(0)), Err(Error::ProviderUnavailable));
    assert_eq!(tick(&mut h, &event(1)), Err(Error::ProviderUnavailable));
    assert_audit(
        &h,
        "source=no-model-unknown decision=unknown latency=unknown reason=provider-failed",
    );
    assert_eq!(h.calls.len(), 2);
    assert!(h.usage().budget_exceeded);
    assert_eq!(h.usage().latency_exceeded, 1);
    assert_eq!(h.usage().missing_usage, 2);
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn per_call_limits_reject_escalations_and_account_for_cost() {
    let base = Config {
        quiet_hours: None,
        max_prompt_tokens: 96,
        max_generated_tokens: 12,
        ..Config::default()
    };
    let mut exact = Harness::new_legacy(Fake, base);
    assert!(tick(&mut exact, &event(0)).unwrap().escalation.is_some());
    assert!(!exact.usage().budget_exceeded);
    for cfg in [
        Config {
            max_prompt_tokens: 95,
            ..base
        },
        Config {
            max_generated_tokens: 11,
            ..base
        },
    ] {
        let mut h = Harness::new_legacy(Fake, cfg);
        assert_eq!(tick(&mut h, &event(0)), Err(Error::InvalidOutput));
        assert!(h.usage().budget_exceeded);
        assert_eq!(h.usage().tokens_exceeded, 1);
        assert_eq!(h.usage().prompt_tokens, 96);
        assert_eq!(h.usage().generated_tokens, 12);
        assert!(h.noise.is_empty());
    }
}
