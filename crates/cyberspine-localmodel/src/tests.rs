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
    snapshot.facts.insert(0, event(0).facts.remove(0));
    assert_eq!(tick(&mut h, &snapshot), Err(Error::Privacy));
    snapshot.facts.pop();
    snapshot.facts[0].payload = "private text".into();
    assert_eq!(tick(&mut h, &snapshot), Err(Error::InvalidSnapshot));
    snapshot.facts.clear();
    assert_eq!(tick(&mut h, &snapshot), Err(Error::InvalidSnapshot));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn rolling_caps_and_quiet_hours_precede_inference() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(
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
    let mut h = Harness::new(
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
    let mut exact = Harness::new(Fake, base);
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
        let mut h = Harness::new(Fake, cfg);
        assert_eq!(tick(&mut h, &event(0)), Err(Error::InvalidOutput));
        assert!(h.usage().budget_exceeded);
        assert_eq!(h.usage().tokens_exceeded, 1);
        assert_eq!(h.usage().prompt_tokens, 96);
        assert_eq!(h.usage().generated_tokens, 12);
        assert!(h.noise.is_empty());
    }
}
