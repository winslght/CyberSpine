use super::*;
use crate::resident::{Session::Unlocked, Settings};
use cyberspine_cognition::LimbTask;
use std::time::Instant;

fn change(host: &Controller, from: &str, to: &str) -> Settings {
    host.settings()
        .import(
            &host.settings().export().replace(from, to),
            Consent::Explicit,
        )
        .unwrap()
}

fn task() -> LimbTask {
    LimbTask {
        objective: "Review".into(),
        scope_id: "synthetic".into(),
        allowed_tools: vec![],
        permissions: vec![],
        timeout: Duration::from_secs(1),
        cancellation_id: "test".into(),
        intent: Intent::NoActionAuthority,
    }
}

#[test]
fn defaults_deny_even_at_noon_and_import_is_not_runtime_consent() {
    let now = at(43_200_000);
    let mut host = Controller::new(now, None, Duration::ZERO, vec![]).unwrap();
    host.start(now);
    let calls = Rc::new(Cell::new(0));
    host.register(Power, Box::new(probe(calls.clone())))
        .unwrap();
    for (from, to) in [
        ("power=false", "power=true"),
        ("limbs=false", "limbs=true"),
        ("top_brain=false", "top_brain=true"),
        ("inferences_per_minute=0", "inferences_per_minute=1"),
        ("timeout_ms=2000", "timeout_ms=2001"),
        ("quiet_start_minute=1320", "quiet_start_minute=1321"),
    ] {
        let next = change(&host, from, to);
        assert!(host.apply_settings(now, next, None).is_err());
        assert_eq!(host.settings(), &Settings::default());
    }
    assert_eq!(host.verify_empty_audit_details().unwrap(), 6);
    assert_eq!(host.poll(now).unwrap(), 0);
    assert_eq!(calls.get(), 0);
    assert!(host.admit(now, Power, &reading(now.unix_ms)).is_err());
    let mut mind = Mind::default();
    assert!(
        host.tick(now, &mut mind, &mut Brain::default())
            .unwrap()
            .is_none()
    );
    assert_eq!(mind.0, 0);
    assert!(
        host.dispatch_limb::<()>(now, Unlocked, &task(), |_| panic!())
            .is_err()
    );
}

#[test]
fn digest_epoch_expiry_and_unbound_source_fail_before_any_live_change() {
    let (mut host, calls) = running(None);
    let old = host.settings().clone();
    let next = change(&host, "limbs=false", "limbs=true");
    let proof = host.confirm_settings(at(0), &next, Consent::Explicit);
    let swapped = next
        .import(
            &next.export().replace("timeout_ms=2000", "timeout_ms=1999"),
            Consent::Explicit,
        )
        .unwrap();
    assert!(host.apply_settings(at(1), swapped, proof).is_err());
    let proof = host.confirm_settings(at(0), &next, Consent::Explicit);
    assert!(
        host.apply_settings(at(60_000), next.clone(), proof)
            .is_err()
    );
    let (other, _) = running(None);
    let proof = other.confirm_settings(at(0), &next, Consent::Explicit);
    assert!(host.apply_settings(at(1), next.clone(), proof).is_err());
    let partial = old
        .import(
            &old.export()
                .replace("power=true", "power=false")
                .replace("memory_load=false", "memory_load=true"),
            Consent::Explicit,
        )
        .unwrap();
    let proof = host.confirm_settings(at(0), &partial, Consent::Explicit);
    assert!(host.apply_settings(at(1), partial, proof).is_err());
    assert_eq!(host.settings(), &old);
    assert_eq!(host.policy().high_water_ms(), Some(0));
    assert_eq!(host.poll(at(1)).unwrap(), 1);
    assert_eq!(calls.get(), 1);
    let stale = host.confirm_settings(at(1), &next, Consent::Explicit);
    let proof = host.confirm_settings(at(1), &next, Consent::Explicit);
    host.apply_settings(at(1), next.clone(), proof).unwrap();
    assert_eq!(
        host.dispatch_limb(at(1), Unlocked, &task(), |_| Ok(7))
            .unwrap(),
        7
    );
    host.apply_settings(at(1), old.clone(), None).unwrap();
    assert!(host.apply_settings(at(1), next, stale).is_err());
    assert_eq!(host.settings(), &old);
    assert!(
        host.dispatch_limb::<()>(at(1), Unlocked, &task(), |_| panic!())
            .is_err()
    );
}

#[test]
fn local_window_wraps_with_inclusive_start_and_exclusive_end() {
    let (mut host, _) = running(None);
    configure(&mut host, 0, |s| {
        s.replace("quiet_end_minute=1439", "quiet_end_minute=420")
            .replace("limbs=false", "limbs=true")
    });
    for (ms, quiet) in [
        (1320 * 60_000 - 1, false),
        (1320 * 60_000, true),
        (1440 * 60_000, true),
        ((1440 + 420) * 60_000 - 1, true),
        ((1440 + 420) * 60_000, false),
    ] {
        let clock = Clock {
            offset_minutes_east: 180,
            ..at(ms - 180 * 60_000)
        };
        let result = host.dispatch_limb(clock, Unlocked, &task(), |_| Ok(()));
        assert_eq!(result.is_err(), quiet);
        assert_eq!(host.policy().quiet(), quiet);
    }
}

#[test]
fn disabling_top_brain_blocks_disclosure_while_local_mind_still_runs() {
    let (mut host, _) = running(None);
    let next = change(&host, "top_brain=true", "top_brain=false");
    host.apply_settings(at(0), next, None).unwrap();
    host.poll(at(1)).unwrap();
    let (mut mind, mut brain) = (Mind::default(), Brain::default());
    assert!(matches!(
        host.tick(at(1), &mut mind, &mut brain),
        Err(Error::Cognition(ModelError::Privacy))
    ));
    assert_eq!(mind.0, 1);
    assert!(brain.0.is_empty());
}

struct Cost {
    tokens: Option<u32>,
    lag: Duration,
    calls: usize,
}
impl Metered for Cost {
    fn set_bounds(&mut self, tokens: u32, deadline: Instant) -> Result<(), ModelError> {
        assert_eq!(tokens, 4);
        assert!(deadline <= Instant::now() + Duration::from_millis(20));
        Ok(())
    }
    fn generated_tokens(&self) -> Option<u32> {
        self.tokens
    }
}
impl LocalMind for Cost {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, ModelError> {
        self.calls += 1;
        std::thread::sleep(self.lag);
        Mind::default().perceive(input)
    }
}

#[test]
fn failed_attempts_consume_the_rolling_budget_across_reconfiguration() {
    for (tokens, lag) in [(Some(5), 0), (None, 0), (Some(4), 25)] {
        let (mut host, _) = running(None);
        let caps = host
            .settings()
            .import(
                &host
                    .settings()
                    .export()
                    .replace(
                        "generated_tokens_per_call=64",
                        "generated_tokens_per_call=4",
                    )
                    .replace("timeout_ms=2000", "timeout_ms=20")
                    .replace("inferences_per_minute=3", "inferences_per_minute=1"),
                Consent::Absent,
            )
            .unwrap();
        host.apply_settings(at(0), caps.clone(), None).unwrap();
        assert!(
            host.apply_settings(
                at(0),
                change(
                    &host,
                    "generated_tokens_per_call=4",
                    "generated_tokens_per_call=5"
                ),
                None
            )
            .is_err()
        );
        let mut mind = Cost {
            tokens,
            lag: Duration::from_millis(lag),
            calls: 0,
        };
        let mut brain = Brain::default();
        host.poll(at(1)).unwrap();
        assert!(matches!(
            host.tick(at(1), &mut mind, &mut brain),
            Err(Error::Cognition(ModelError::LimitExceeded))
        ));
        assert!(brain.0.is_empty());
        host.apply_settings(at(2), caps, None).unwrap();
        assert!(
            host.tick(at(60_000), &mut mind, &mut brain)
                .unwrap()
                .is_none()
        );
        assert_eq!(mind.calls, 1);
        mind.tokens = Some(4);
        mind.lag = Duration::ZERO;
        assert!(
            host.tick(at(60_001), &mut mind, &mut brain)
                .unwrap()
                .is_some()
        );
        assert_eq!(mind.calls, 2);
    }
}

#[test]
fn fixed_audit_codes_and_failed_audit_commit_preserve_live_state() {
    let path = std::env::temp_dir().join(format!(
        "settings-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let (mut host, calls) = running(None);
    host.install_test_store(Store::open(&path).unwrap());
    let next = change(&host, "limbs=false", "limbs=true");
    assert!(host.apply_settings(at(1), next.clone(), None).is_err());
    let proof = host.confirm_settings(at(1), &next, Consent::Explicit);
    host.apply_settings(at(1), next.clone(), proof).unwrap();
    // Release the resident's exclusive SQLite lock for inspection and fault injection.
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let rows: Vec<String> = db.prepare("SELECT actor || '/' || action || '/' || subject || '/' || detail_json FROM audit ORDER BY id")
        .unwrap().query_map([],|row|row.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
    assert_eq!(
        rows,
        [
            "agent/settings_rejected/consent_required/null",
            "agent/settings_applied/confirmed/null"
        ]
    );
    db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.action='settings_applied' BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    let disabled = change(&host, "power=true", "power=false");
    assert!(matches!(
        host.apply_settings(at(2), disabled, None),
        Err(Error::Store(_))
    ));
    assert_eq!(host.settings(), &next);
    assert_eq!(host.policy().high_water_ms(), Some(1));
    assert_eq!(host.verify_empty_audit_details().unwrap(), 3);
    assert_eq!(host.poll(at(2)).unwrap(), 1);
    assert_eq!(calls.get(), 1);
    drop(host);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn changing_only_the_basis_requires_bound_consent_even_at_zero_offset() {
    use cyberspine_resident::FixedOffset;
    let (mut host, _) = running(None);
    let local = host.settings().clone();
    let legacy = change(&host, "schema_version=2", "schema_version=1");
    assert!(host.apply_settings(at(0), legacy.clone(), None).is_err());
    let proof = host.confirm_settings(at(0), &legacy, Consent::Explicit);
    assert!(host.apply_settings(at(0), local.clone(), proof).is_err());
    let proof = host.confirm_settings(at(0), &legacy, Consent::Explicit);
    host.apply_settings(at(0), legacy, proof).unwrap();

    // 22:00 UTC is midnight locally, outside this fixture's 22:00–23:59.
    let now = Clock::sample(1320 * 60_000, &FixedOffset(120));
    host.poll(now).unwrap();
    assert!(host.policy().quiet());
    assert!(host.apply_settings(now, local.clone(), None).is_err());
    let proof = host.confirm_settings(now, &local, Consent::Explicit);
    host.apply_settings(now, local, proof).unwrap();
    assert!(!host.policy().quiet());
}

#[test]
fn missing_offset_blocks_work_and_settings_until_a_fresh_sample() {
    use cyberspine_resident::WindowsOffsetStub;
    let (mut host, _) = running(None);
    configure(&mut host, 0, |s| s.replace("limbs=false", "limbs=true"));
    let unknown = Clock::sample(1, &WindowsOffsetStub);
    assert!(
        host.confirm_settings(unknown, host.settings(), Consent::Explicit)
            .is_none()
    );
    assert!(
        host.apply_settings(unknown, host.settings().clone(), None)
            .is_err()
    );
    assert!(
        host.dispatch_limb::<()>(unknown, Unlocked, &task(), |_| panic!())
            .is_err()
    );
    assert!(host.policy().quiet());
    assert_eq!(host.policy().state(), Phase::Running);
    host.dispatch_limb(at(2), Unlocked, &task(), |_| Ok(()))
        .unwrap();
}

#[test]
fn extending_local_quiet_is_free_but_shifting_equal_duration_requires_consent() {
    let (mut host, _) = running(None);
    let extended = change(&host, "quiet_end_minute=1439", "quiet_end_minute=420");
    host.apply_settings(at(0), extended, None).unwrap();
    let shifted = change(&host, "quiet_start_minute=1320", "quiet_start_minute=1321");
    let shifted = shifted
        .import(
            &shifted
                .export()
                .replace("quiet_end_minute=420", "quiet_end_minute=421"),
            Consent::Explicit,
        )
        .unwrap();
    assert!(host.apply_settings(at(1), shifted, None).is_err());
}
