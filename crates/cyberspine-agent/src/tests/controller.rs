mod enforcement;
use crate::resident::{Consent, Metered};

fn configure(host: &mut Controller, time: i64, edit: impl FnOnce(String) -> String) {
    let next = host
        .settings()
        .import(&edit(host.settings().export()), Consent::Explicit)
        .unwrap();
    let proof = host.simulate_review(at(time), &next);
    host.apply_settings(at(time), next, proof).unwrap();
}

fn fixture_settings(host: &mut Controller) {
    configure(host, 0, |s| {
        s.replace("power=false", "power=true")
            .replace("top_brain=false", "top_brain=true")
            .replace("inferences_per_minute=0", "inferences_per_minute=3")
            .replace("quiet_end_minute=420", "quiet_end_minute=1439")
    });
}

macro_rules! synthetic_meter {
    ($ty:ty) => {
        impl Metered for $ty {
            fn set_bounds(&mut self, _: u32, _: std::time::Instant) -> Result<(), ModelError> {
                Ok(())
            }
            fn generated_tokens(&self) -> Option<u32> {
                Some(0)
            }
        }
    };
}
synthetic_meter!(Mind);
mod history;
mod memory_adapter;
mod revocations;

use super::*;
use crate::resident::DropAudit;
use cyberspine_cognition::{Claim, Error as ModelError, Escalation};
use cyberspine_resident::{
    Clock, Pause, QuietHours, RecoveryEvent, RestartPolicy, SourceId::*, State as Phase,
};

fn at(unix_ms: i64) -> Clock {
    Clock {
        unix_ms,
        offset_minutes_east: 0,
    }
}

type Controller = ResidentController<Vec<DropAudit>>;

fn running(hours: Option<QuietHours>) -> (Controller, Arc<AtomicUsize>) {
    let mut host = Controller::new(at(0), hours, Duration::ZERO, vec![]).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    host.register(Power, Box::new(probe(calls.clone())))
        .unwrap();
    host.start(at(0));
    fixture_settings(&mut host);
    (host, calls)
}

#[derive(Default)]
struct Mind(usize);
impl LocalMind for Mind {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, ModelError> {
        self.0 += 1;
        assert!(input.prior_summary.is_none());
        let escalation = input.snapshot.facts.first().map(|fact| Escalation {
            question: "Check power?".into(),
            evidence_fact_ids: vec![fact.id.clone()],
            confidence_milli: 800,
        });
        Ok(LocalMindOutput {
            summary: "checked".into(),
            hypotheses: vec![],
            escalation,
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default)]
struct Brain(Vec<i64>);
impl TopBrain for Brain {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<TopBrainResponse, ModelError> {
        self.0.push(request.requested_at_ms);
        assert_eq!(request.evidence[0].source, "test.power");
        Ok(TopBrainResponse {
            expires_at_ms: request.requested_at_ms + 1000,
            claims: vec![Claim {
                availability: Availability::Observed,
                evidence_fact_ids: request.escalation.evidence_fact_ids.clone(),
            }],
            recommendations: vec![],
            plan: "Review".into(),
            proposals: vec![],
            intent: Intent::NoActionAuthority,
        })
    }
}

#[test]
fn coarse_status_provider_reads_live_resident_and_only_returns_buckets_and_labels() {
    use crate::resident::Session;
    use cyberspine_mcp::coarse_resident_status_result;

    let (host, calls) = running(None);
    let host = Arc::new(Mutex::new(host));
    let observation = Arc::new(Mutex::new((at(1), Session::Unlocked, Some(0))));
    let provider = ResidentController::coarse_status_provider(&host, {
        let observation = Arc::clone(&observation);
        move || Some(*observation.lock().unwrap())
    });
    let read = |expected: Value| {
        let status = provider.coarse_resident_status();
        let result = json!(coarse_resident_status_result(status));
        assert_eq!(
            result,
            json!({
                "resultType": "complete",
                "isError": false,
                "structuredContent": expected,
                "content": [{"type": "text", "text": expected.to_string()}]
            })
        );
        result
    };
    read(json!({
        "state": "running",
        "pending_proposal_count_bucket": "zero",
        "last_episode_kind": null
    }));

    let at_ms = 12_345;
    let mut fact = reading(at_ms);
    fact.id = "private-window-title".into();
    fact.payload = json!({"online": "/private/workspace"});
    {
        let mut host = host.lock().unwrap();
        let hidden = Fact {
            id: "hidden-fact".into(),
            privacy: PrivacyLevel::Sensitive,
            ..fact.clone()
        };
        assert!(host.admit(at(at_ms), Power, &hidden).unwrap());
    }
    *observation.lock().unwrap() = (at(at_ms), Session::Unlocked, Some(1));
    read(json!({
        "state": "running",
        "pending_proposal_count_bucket": "one",
        "last_episode_kind": null
    }));
    assert!(host.lock().unwrap().admit(at(at_ms), Power, &fact).unwrap());
    read(json!({
        "state": "running",
        "pending_proposal_count_bucket": "one",
        "last_episode_kind": "fact"
    }));

    host.lock().unwrap().pause(at(at_ms), Pause::Full);
    let expected = json!({
        "state": "paused",
        "pending_proposal_count_bucket": "two_or_more",
        "last_episode_kind": "fact"
    });
    *observation.lock().unwrap() = (at(at_ms), Session::Unlocked, Some(2));
    let two = read(expected.clone());
    *observation.lock().unwrap() = (at(at_ms), Session::Unlocked, Some(usize::MAX));
    assert_eq!(read(expected), two);

    *observation.lock().unwrap() = (at(at_ms + 300_000), Session::Unlocked, Some(0));
    read(json!({
        "state": "paused",
        "pending_proposal_count_bucket": "zero",
        "last_episode_kind": null
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    drop(host);
    assert!(provider.coarse_resident_status().is_none());
}

#[test]
fn both_pauses_block_poll_push_and_providers_until_resume() {
    let (mut host, calls) = running(None);
    let (mut mind, mut brain) = (Mind::default(), Brain::default());
    assert!(host.admit(at(1), Power, &reading(1)).unwrap());
    for mode in [Pause::Sensing, Pause::Full] {
        host.pause(at(2), mode);
        host.start(at(2));
        assert_eq!(host.poll(at(2)).unwrap(), 0);
        assert!(matches!(
            host.admit(at(2), Power, &reading(2)),
            Err(Error::Rejected)
        ));
        assert!(host.tick(at(2), &mut mind, &mut brain).unwrap().is_none());
    }
    assert_eq!(host.audit().len(), 2);
    assert_eq!(
        (calls.load(Ordering::SeqCst), mind.0, brain.0.len()),
        (0, 0, 0)
    );
    host.resume(at(3));
    assert!(host.tick(at(3), &mut mind, &mut brain).unwrap().is_some());
    // Pause rebases the live position: pre-pause facts are not replayed.
    assert_eq!((mind.0, brain.0), (1, Vec::<i64>::new()));
}

#[test]
fn quiet_entry_and_exit_use_tick_clock_and_keep_sensing() {
    let (mut host, calls) = running(QuietHours::new(1, 2));
    let (mut mind, mut brain) = (Mind::default(), Brain::default());
    assert!(!host.policy().quiet());
    assert!(
        host.tick(at(60_000), &mut mind, &mut brain)
            .unwrap()
            .is_none()
    );
    assert!(host.policy().quiet());
    assert_eq!(host.poll(at(119_999)).unwrap(), 1);
    assert!(
        host.tick(at(119_999), &mut mind, &mut brain)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        (calls.load(Ordering::SeqCst), mind.0, brain.0.len()),
        (1, 0, 0)
    );
    host.tick(at(120_000), &mut mind, &mut brain).unwrap();
    assert_eq!((mind.0, brain.0), (1, vec![120_000]));
}

#[test]
fn revocation_clears_context_and_audits_without_untrusted_fields() {
    let (mut host, calls) = running(None);
    let (mut mind, mut brain) = (Mind::default(), Brain::default());
    assert_eq!(host.poll(at(1)).unwrap(), 1);
    host.tick(at(1), &mut mind, &mut brain).unwrap();
    let mut forged = reading(2);
    forged.source = "private".into();
    forged.id = "secret".into();
    forged.payload = json!({"title":"hidden"});
    assert!(host.admit(at(2), Power, &forged).is_err());
    assert!(host.admit(at(2), CpuLoad, &reading(2)).is_err());
    host.apply_settings(
        at(2),
        host.settings()
            .import(
                &host
                    .settings()
                    .export()
                    .replace("power=true", "power=false"),
                Consent::Absent,
            )
            .unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(host.poll(at(2)).unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let mut late = reading(2);
    late.id = "late".into();
    assert!(matches!(
        host.admit(at(2), Power, &late),
        Err(Error::Rejected)
    ));
    assert_eq!(host.audit().len(), 3);
    for entry in host.audit() {
        assert_eq!(
            *entry,
            DropAudit {
                created_at_ms: 2,
                actor: "agent",
                action: "fact_dropped",
                subject: "sensor",
                detail: Value::Null
            }
        );
    }
    configure(&mut host, 3, |s| s.replace("power=false", "power=true"));
    host.tick(at(3), &mut mind, &mut brain).unwrap();
    assert_eq!((mind.0, brain.0), (2, vec![1]));
}

#[test]
fn crash_defaults_to_pause_and_never_restores_source_grants() {
    let (host, _) = running(None);
    let saved = host.policy().lifecycle_snapshot().unwrap();
    let restart =
        |policy| Controller::restart(at(1), None, Duration::ZERO, vec![], saved, policy).unwrap();
    let mut paused = restart(RestartPolicy::default());
    paused.start(at(1));
    assert_eq!(paused.policy().state(), Phase::Paused(Pause::Full));
    paused.resume(at(2));
    assert_eq!(paused.policy().state(), Phase::Running);
    assert!(!paused.policy().may_collect(Power));
    let opted_in = restart(RestartPolicy::ResumeRunning);
    assert_eq!(opted_in.policy().state(), Phase::Running);
    assert!(!opted_in.policy().may_collect(Power));
}

#[test]
fn rollback_and_bad_version_latch_recovery_even_with_opt_in() {
    let (mut host, _) = running(None);
    host.start(at(10));
    let mut saved = host.policy().lifecycle_snapshot().unwrap();
    let restart = |time, record| {
        Controller::restart(
            at(time),
            None,
            Duration::ZERO,
            vec![],
            record,
            RestartPolicy::ResumeRunning,
        )
        .unwrap()
    };
    let faulted = restart(9, saved);
    assert_eq!(
        faulted.policy().recovery(),
        Some(RecoveryEvent::ClockRollback)
    );
    let mut again = restart(10, faulted.policy().lifecycle_snapshot().unwrap());
    again.resume(at(10));
    assert_eq!(again.policy().state(), Phase::Paused(Pause::Full));
    again.acknowledge_recovery(at(10));
    again.resume(at(10));
    assert_eq!(again.policy().state(), Phase::Running);
    saved.version += 1;
    let corrupt = restart(11, saved);
    assert_eq!(
        corrupt.policy().recovery(),
        Some(RecoveryEvent::CorruptState)
    );
    assert_eq!(corrupt.policy().state(), Phase::Paused(Pause::Full));
}

#[test]
fn repeated_start_and_stop_preserve_grants_then_close_permanently() {
    let (mut host, calls) = running(None);
    host.start(at(1));
    assert!(host.policy().may_collect(Power));
    host.stop(at(2));
    host.stop(at(3));
    host.start(at(4));
    assert_eq!(host.policy().state(), Phase::Stopped);
    assert_eq!(host.poll(at(5)).unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        host.tick(at(5), &mut Mind::default(), &mut Brain::default())
            .unwrap()
            .is_none()
    );
}

#[test]
fn poll_cannot_claim_another_enabled_collectors_identity() {
    let (mut host, power_calls) = running(None);
    let other_calls = Arc::new(AtomicUsize::new(0));
    let mut other = probe(other_calls.clone());
    // Probe always emits test.power, even with a different descriptor.
    other.0.id = "test.cpu".into();
    host.register(CpuLoad, Box::new(other)).unwrap();
    configure(&mut host, 0, |s| {
        s.replace("cpu_load=false", "cpu_load=true")
    });
    assert_eq!(host.poll(at(1)).unwrap(), 1);
    assert_eq!(
        (
            power_calls.load(Ordering::SeqCst),
            other_calls.load(Ordering::SeqCst)
        ),
        (1, 1)
    );
    assert_eq!(host.audit().len(), 1);
    configure(&mut host, 2, |s| {
        s.replace("cpu_load=true", "cpu_load=false")
    });
    host.poll(at(2)).unwrap();
    assert_eq!(
        (
            power_calls.load(Ordering::SeqCst),
            other_calls.load(Ordering::SeqCst)
        ),
        (2, 1)
    );
}

#[test]
fn quiet_exit_does_not_override_a_saved_pause() {
    let hours = QuietHours::new(1, 2);
    let (mut host, _) = running(hours);
    host.pause(at(60_000), Pause::Sensing);
    let saved = host.policy().lifecycle_snapshot().unwrap();
    let mut restored = Controller::restart(
        at(119_999),
        hours,
        Duration::ZERO,
        vec![],
        saved,
        RestartPolicy::ResumeRunning,
    )
    .unwrap();
    configure(&mut restored, 119_999, |s| {
        s.replace("quiet_end_minute=420", "quiet_end_minute=1439")
    });
    assert!(restored.policy().quiet());
    let (mut mind, mut brain) = (Mind::default(), Brain::default());
    assert!(
        restored
            .tick(at(120_000), &mut mind, &mut brain)
            .unwrap()
            .is_none()
    );
    assert!(!restored.policy().quiet());
    assert_eq!(restored.policy().state(), Phase::Paused(Pause::Sensing));
    assert_eq!((mind.0, brain.0.len()), (0, 0));
}

#[test]
fn status_audits_denials_and_reports_only_known_unlocked_states() {
    use crate::resident::Session::{Locked, Unknown, Unlocked};
    let mut host = Controller::new(at(0), None, Duration::ZERO, vec![]).unwrap();
    assert!(host.audited_status(at(0), Unlocked).is_err());
    host.start(at(0));
    for session in [Locked, Unknown] {
        assert!(host.audited_status(at(0), session).is_err());
    }
    assert!(host.policy().quiet());
    let available = json!({"availability":"available"});
    assert_eq!(
        json!(host.audited_status(at(0), Unlocked).unwrap()),
        available
    );
    for mode in [Pause::Sensing, Pause::Full] {
        host.pause(at(1), mode);
        assert!(host.audited_status(at(1), Locked).is_err());
        let status = host.audited_status(at(1), Unlocked).unwrap();
        assert_eq!(json!(status), available);
        assert_eq!(host.policy().state(), Phase::Paused(mode));
        host.resume(at(1));
    }
    assert_eq!(host.verify_empty_audit_details().unwrap(), 8);
    // Clock rollback forces recovery, which must not look like an ordinary pause.
    assert!(host.audited_status(at(0), Unlocked).is_err());
    host.stop(at(2));
    assert!(host.audited_status(at(2), Unlocked).is_err());
}

#[test]
fn status_excludes_settings_sources_and_audit_payloads() {
    let (mut host, calls) = running(None);
    // Settings accept only fixed scalars. Use a distinctive valid decimal canary.
    configure(&mut host, 1, |s| {
        s.replace("timeout_ms=2000", "timeout_ms=1739")
    });
    assert!(host.settings().export().contains("timeout_ms=1739"));
    host.test_agent()
        .state()
        .unwrap()
        .store
        .append_audit(
            1,
            "test",
            "fixture",
            "subject-canary",
            json!({"value":"audit-canary"}),
        )
        .unwrap();
    let status = host
        .audited_status(at(60_000), crate::resident::Session::Unlocked)
        .unwrap();
    let wire = json!(status);
    assert_eq!(wire, json!({"availability":"available"}));
    for marker in [
        "1739",
        "timeout_ms",
        "test.power",
        "subject-canary",
        "audit-canary",
    ] {
        assert!(!wire.to_string().contains(marker));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
