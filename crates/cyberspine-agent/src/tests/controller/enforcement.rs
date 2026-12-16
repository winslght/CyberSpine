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
    let calls = Arc::new(AtomicUsize::new(0));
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
    assert_eq!(calls.load(Ordering::SeqCst), 0);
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
    let proof = host.simulate_review(at(0), &next);
    let swapped = next
        .import(
            &next.export().replace("timeout_ms=2000", "timeout_ms=1999"),
            Consent::Explicit,
        )
        .unwrap();
    assert!(host.apply_settings(at(1), swapped, proof).is_err());
    let proof = host.simulate_review(at(0), &next);
    assert!(
        host.apply_settings(at(60_000), next.clone(), proof)
            .is_err()
    );
    let (other, _) = running(None);
    let proof = other.simulate_review(at(0), &next);
    assert!(host.apply_settings(at(1), next.clone(), proof).is_err());
    let partial = old
        .import(
            &old.export()
                .replace("power=true", "power=false")
                .replace("memory_load=false", "memory_load=true"),
            Consent::Explicit,
        )
        .unwrap();
    let proof = host.simulate_review(at(0), &partial);
    assert!(host.apply_settings(at(1), partial, proof).is_err());
    assert_eq!(host.settings(), &old);
    assert_eq!(host.policy().high_water_ms(), Some(0));
    assert_eq!(host.poll(at(1)).unwrap(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let stale = host.simulate_review(at(1), &next);
    let proof = host.simulate_review(at(1), &next);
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
fn failed_audit_blocks_widening_but_revokes_and_flushes_in_order() {
    let path = std::env::temp_dir().join(format!(
        "settings-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let (mut host, calls) = running(None);
    host.install_test_store(Store::open(&path).unwrap());
    let next = change(&host, "limbs=false", "limbs=true");
    assert!(host.apply_settings(at(1), next.clone(), None).is_err());
    let proof = host.simulate_review(at(1), &next);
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
    let wider = change(&host, "timeout_ms=2000", "timeout_ms=2001");
    let proof = host.simulate_review(at(2), &wider);
    assert!(matches!(
        host.apply_settings(at(2), wider, proof),
        Err(Error::Store(_))
    ));
    assert_eq!(host.settings(), &next);
    assert_eq!(host.policy().high_water_ms(), Some(1));
    assert_eq!(host.poll(at(2)).unwrap(), 1);

    let disabled = change(&host, "power=true", "power=false");
    host.apply_settings(at(3), disabled, None).unwrap();
    assert!(host.audit_degraded());
    assert!(!host.policy().may_collect(Power));
    assert_eq!(host.poll(at(3)).unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        host.test_agent()
            .state()
            .unwrap()
            .store
            .recent_facts(10)
            .unwrap()
            .is_empty()
    );
    let disabled = change(&host, "limbs=true", "limbs=false");
    host.apply_settings(at(4), disabled, None).unwrap();
    assert!(
        host.dispatch_limb::<()>(at(4), Unlocked, &task(), |_| panic!())
            .is_err()
    );

    // Only the second pending row fails. A fresh widening would succeed
    // at the sink, but must wait behind that row.
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TRIGGER refuse; CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.created_at_ms=4 BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    let proof = host.simulate_review(at(5), &next);
    assert!(host.apply_settings(at(5), next.clone(), proof).is_err());
    assert!(host.audit_degraded());
    assert!(!host.policy().may_collect(Power));
    assert_eq!(host.verify_empty_audit_details().unwrap(), 5);

    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    let proof = host.simulate_review(at(6), &next);
    host.apply_settings(at(6), next, proof).unwrap();
    assert!(!host.audit_degraded());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 7);
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let times: Vec<i64> = db
        .prepare("SELECT created_at_ms FROM audit WHERE action='settings_applied' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(times, [1, 3, 4, 6]);
    drop(db);
    drop(host);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn changing_only_the_basis_requires_bound_consent_even_at_zero_offset() {
    use cyberspine_resident::FixedOffset;
    let (mut host, _) = running(None);
    let local = host.settings().clone();
    let legacy = host
        .settings()
        .import(
            &host
                .settings()
                .export()
                .replace("schema_version=3", "schema_version=1")
                .replace("unlock_suggestion=false\n", ""),
            Consent::Explicit,
        )
        .unwrap();
    assert!(host.apply_settings(at(0), legacy.clone(), None).is_err());
    let proof = host.simulate_review(at(0), &legacy);
    // A mismatched witness cannot veto an unchanged snapshot.
    host.apply_settings(at(0), local.clone(), proof).unwrap();
    let wrong_basis = host.simulate_review(at(0), &local);
    assert!(
        host.apply_settings(at(0), legacy.clone(), wrong_basis)
            .is_err()
    );
    let proof = host.simulate_review(at(0), &legacy);
    host.apply_settings(at(0), legacy, proof).unwrap();

    // 22:00 UTC is midnight locally, outside this fixture's 22:00–23:59.
    let now = Clock::sample(1320 * 60_000, &FixedOffset(120));
    host.poll(now).unwrap();
    assert!(host.policy().quiet());
    assert!(host.apply_settings(now, local.clone(), None).is_err());
    let proof = host.simulate_review(now, &local);
    host.apply_settings(now, local, proof).unwrap();
    assert!(!host.policy().quiet());
}

#[test]
fn missing_offset_blocks_work_and_settings_until_a_fresh_sample() {
    use cyberspine_resident::WindowsOffsetStub;
    let (mut host, _) = running(None);
    configure(&mut host, 0, |s| s.replace("limbs=false", "limbs=true"));
    let unknown = Clock::sample(1, &WindowsOffsetStub);
    let next = change(&host, "timeout_ms=2000", "timeout_ms=2001");
    let witness = host.simulate_review(at(0), &next);
    assert!(host.apply_settings(unknown, next, witness).is_err());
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

#[test]
fn disable_purges_rows_history_and_cognition_without_reactivation() {
    let (mut host, _) = running(None);
    host.poll(at(1)).unwrap();
    host.tick(at(1), &mut Mind::default(), &mut Brain::default())
        .unwrap();
    assert!(host.test_agent().cognition.summary().is_some());
    let disabled = change(&host, "power=true", "power=false");
    host.apply_settings(at(2), disabled, None).unwrap();
    assert!(host.test_agent().cognition.summary().is_none());
    assert!(
        host.audited_recall(at(2), Unlocked, PrivacyLevel::Internal, 10)
            .unwrap()
            .records
            .is_empty()
    );
    let state = host.test_agent().state().unwrap();
    assert!(state.store.current_facts(2).unwrap().is_empty());
    assert!(state.store.recent_facts(10).unwrap().is_empty());
    assert!(state.store.search_fact_ids("power", 10).unwrap().is_empty());
}

#[test]
fn late_callbacks_cannot_cross_revision_or_same_instant_reactivation() {
    let (mut host, _) = running(None);
    let first = host.begin_source(at(1), Power).unwrap();
    configure(&mut host, 1, |s| {
        s.replace("top_brain=true", "top_brain=false")
    });
    assert!(host.commit_source(at(1), first, &reading(1)).is_err());
    let second = host.begin_source(at(1), Power).unwrap();
    configure(&mut host, 1, |s| s.replace("power=true", "power=false"));
    assert!(host.begin_source(at(1), Power).is_err());
    configure(&mut host, 1, |s| s.replace("power=false", "power=true"));
    assert!(host.commit_source(at(1), second, &reading(1)).is_err());
    let paused = host.begin_source(at(1), Power).unwrap();
    host.pause(at(1), Pause::Sensing);
    host.resume(at(1));
    assert!(host.commit_source(at(1), paused, &reading(1)).is_err());
    assert_eq!(host.stale_results(), 3);
    assert!(host.audited_snapshot(at(1)).unwrap().facts.is_empty());
    let fresh = host.begin_source(at(1), Power).unwrap();
    assert!(host.commit_source(at(1), fresh, &reading(1)).unwrap());
}

#[test]
fn emergency_stop_survives_total_audit_failure_and_ring_overflow() {
    let (mut host, _) = running(None);
    configure(&mut host, 0, |s| s.replace("limbs=false", "limbs=true"));
    let callback = host.begin_source(at(0), Power).unwrap();
    let path = std::env::temp_dir().join(format!(
        "stop-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    drop(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    for t in 1..=70 {
        let next = change(
            &host,
            &format!("timeout_ms={}", 2001 - t),
            &format!("timeout_ms={}", 2000 - t),
        );
        host.apply_settings(at(t), next, None).unwrap();
    }
    host.stop(at(71));
    assert_eq!(host.policy().state(), Phase::Stopped);
    assert!(host.audit_degraded());
    assert_eq!(host.settings(), &host.settings().revoked());
    assert!(host.commit_source(at(71), callback, &reading(71)).is_err());
    assert_eq!(host.stale_results(), 1);
    assert!(host.flush_revocations().is_err());
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    host.flush_revocations().unwrap();
    assert!(!host.audit_degraded());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 65);
    drop(host);
    let db = rusqlite::Connection::open(&path).unwrap();
    let edges: Vec<(i64, String)> = db
        .prepare("SELECT created_at_ms, action FROM audit WHERE id IN (1, 2, 65) ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        edges,
        [
            (1, "revocation_overflow".into()),
            (8, "settings_applied".into()),
            (71, "emergency_stop".into())
        ]
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn silently_refused_erasure_blocks_reactivation_until_retry() {
    let (mut host, _) = running(None);
    let path = std::env::temp_dir().join(format!(
        "purge-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    drop(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE DELETE ON events BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    host.poll(at(1)).unwrap();
    let enabled = host.settings().clone();
    let disabled = change(&host, "power=true", "power=false");
    host.apply_settings(at(2), disabled, None).unwrap();
    assert!(!host.policy().may_collect(Power));
    assert!(host.audited_snapshot(at(2)).unwrap().facts.is_empty());
    assert_eq!(
        host.test_agent()
            .state()
            .unwrap()
            .store
            .pending_revocation_count()
            .unwrap(),
        1
    );
    let proof = host.simulate_review(at(3), &enabled);
    assert!(host.apply_settings(at(3), enabled.clone(), proof).is_err());
    assert!(host.audit_degraded());
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    drop(db);
    host.install_test_store(Store::open(&path).unwrap());
    let proof = host.simulate_review(at(4), &enabled);
    host.apply_settings(at(4), enabled, proof).unwrap();
    assert!(!host.audit_degraded());
    assert!(host.audited_snapshot(at(4)).unwrap().facts.is_empty());
    drop(host);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn stale_model_work_cannot_disclose_or_return_a_plan() {
    for stale_before_dispatch in [true, false] {
        let (mut agent, _) = setup(Store::open_in_memory().unwrap());
        agent.state().unwrap().admit(&reading(1), 1).unwrap();
        let mut brain = Brain::default();
        let current = Cell::new(!stale_before_dispatch);
        let result = agent.tick_authorized(1, &mut Mind::default(), Some(&mut brain), &|| {
            current.replace(false)
        });
        assert!(matches!(result, Err(Error::Cognition(ModelError::Privacy))));
        assert_eq!(brain.0.len(), usize::from(!stale_before_dispatch));
    }
}

#[test]
fn restart_rejects_the_previous_controllers_witness_at_the_same_time() {
    let mut host = Controller::new(at(0), None, Duration::ZERO, vec![]).unwrap();
    host.start(at(0));
    let next = change(&host, "limbs=false", "limbs=true");
    let old = host.simulate_review(at(0), &next);
    let saved = host.policy().lifecycle_snapshot().unwrap();
    drop(host);
    let mut restarted = Controller::restart(
        at(0),
        None,
        Duration::ZERO,
        vec![],
        saved,
        RestartPolicy::ResumeRunning,
    )
    .unwrap();
    assert!(matches!(
        restarted.apply_settings(at(0), next.clone(), old),
        Err(Error::Rejected)
    ));
    assert_eq!(restarted.settings(), &Settings::default());
    let fresh = restarted.simulate_review(at(0), &next);
    restarted.apply_settings(at(0), next, fresh).unwrap();
}

#[test]
fn simulated_foreign_reviews_cannot_grant_access_or_veto_revocation() {
    use cyberspine_ui::settings_confirmation::SyntheticReviewer;
    let (mut host, calls) = running(None);
    let next = change(&host, "limbs=false", "limbs=true");
    let foreign = SyntheticReviewer::default();
    assert!(
        host.review_settings(&next)
            .unwrap()
            .simulate(&foreign, 0)
            .is_none()
    );
    let (other, _) = running(None);
    let forged = || other.simulate_review(at(0), &next);
    assert!(matches!(
        host.apply_settings(at(0), next.clone(), forged()),
        Err(Error::Rejected)
    ));
    let disabled = change(&host, "power=true", "power=false");
    host.apply_settings(at(60_000), disabled.clone(), forged())
        .unwrap();
    assert_eq!(host.settings(), &disabled);
    assert_eq!(host.poll(at(60_000)).unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn witness_failures_have_only_fixed_audit_codes_and_no_runtime_effect() {
    use cyberspine_ui::settings_confirmation::SyntheticReviewer;
    let (mut host, _) = running(None);
    let path = std::env::temp_dir().join(format!("witness-{}.db", std::process::id()));
    std::fs::File::create_new(&path).unwrap();
    host.install_test_store(Store::open(&path).unwrap());
    let old = host.settings().clone();
    let next = change(&host, "limbs=false", "limbs=true");
    let mut spent = host.simulate_review(at(0), &next).unwrap();
    assert!(
        spent
            .consume(&next, &SyntheticReviewer::default().revision(), 0)
            .is_err()
    );
    let (other, _) = running(None);
    for (time, witness) in [
        (0, Some(spent)),
        (0, other.simulate_review(at(0), &next)),
        (0, host.simulate_review(at(0), &old)),
        (0, host.simulate_review(at(1), &next)),
        (60_000, host.simulate_review(at(0), &next)),
    ] {
        assert!(matches!(
            host.apply_settings(at(time), next.clone(), witness),
            Err(Error::Rejected)
        ));
        assert_eq!(host.settings(), &old);
    }
    assert_eq!(host.verify_empty_audit_details().unwrap(), 5);
    host.install_test_store(Store::open_in_memory().unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let reasons: Vec<String> = db
        .prepare(
            "SELECT subject FROM audit
                  WHERE action='settings_rejected' AND detail_json='null' ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        reasons,
        [
            "witness_replay",
            "witness_revision",
            "witness_digest",
            "witness_rollback",
            "witness_expired"
        ]
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn durable_advance_and_reopen_reject_witnesses_with_unchanged_controller() {
    let path = std::env::temp_dir().join(format!("review-reopen-{}.db", std::process::id()));
    std::fs::File::create_new(&path).unwrap();
    let (mut host, _) = running(None);
    host.install_test_store(Store::open(&path).unwrap());
    let original = host.settings().clone();
    let next = change(&host, "limbs=false", "limbs=true");
    let revision = |host: &Controller| {
        host.test_agent()
            .state()
            .unwrap()
            .store
            .settings_revision()
            .unwrap()
    };

    // Advance only the store. Candidate, clock and process-local generation stay fixed.
    let stale = host.simulate_review(at(1), &next).unwrap();
    let before = revision(&host);
    host.test_agent()
        .state()
        .unwrap()
        .store
        .enqueue_revocation(1, cyberspine_store::RevocationOutcome::NonWidening)
        .unwrap();
    let advanced = revision(&host);
    assert_ne!(advanced, before);
    assert!(matches!(
        host.apply_settings(at(1), next.clone(), Some(stale)),
        Err(Error::Store(_))
    ));
    assert_eq!(host.settings(), &original);
    assert_eq!(revision(&host), advanced);

    let prior = host.simulate_review(at(1), &next).unwrap();
    host.install_test_store(Store::open_in_memory().unwrap());
    host.install_test_store(Store::open(&path).unwrap());
    let reopened = revision(&host);
    assert_ne!(reopened, advanced);
    assert!(matches!(
        host.apply_settings(at(1), next.clone(), Some(prior)),
        Err(Error::Store(_))
    ));
    assert_eq!(host.settings(), &original);
    assert_eq!(revision(&host), reopened);

    let fresh = host.simulate_review(at(1), &next).unwrap();
    host.apply_settings(at(1), next.clone(), Some(fresh))
        .unwrap();
    assert_eq!(host.settings(), &next);
    assert_ne!(revision(&host), reopened);
    assert_eq!(host.verify_empty_audit_details().unwrap(), 4);
    drop(host);
    let db = rusqlite::Connection::open(&path).unwrap();
    let confirmed: i64 = db
        .query_row(
            "SELECT count(*) FROM audit WHERE action='settings_applied' AND subject='confirmed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(confirmed, 1);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn missing_revision_blocks_reviews_but_allows_narrowing_and_stop() {
    let path = std::env::temp_dir().join(format!("review-damage-{}.db", std::process::id()));
    std::fs::File::create_new(&path).unwrap();
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DELETE FROM settings_revision")
        .unwrap();
    let (mut host, calls) = running(None);
    host.install_test_store(Store::open(&path).unwrap());
    let wider = change(&host, "limbs=false", "limbs=true");
    assert!(matches!(host.review_settings(&wider), Err(Error::Store(_))));
    let disabled = change(&host, "power=true", "power=false");
    host.apply_settings(at(1), disabled.clone(), None).unwrap();
    assert_eq!(host.settings(), &disabled);
    assert_eq!(host.poll(at(1)).unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    host.stop(at(2));
    assert_eq!(host.policy().state(), Phase::Stopped);
    assert!(!host.audit_degraded());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 2);
    drop(host);
    std::fs::remove_file(path).unwrap();
}
