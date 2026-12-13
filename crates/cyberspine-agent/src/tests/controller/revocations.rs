use super::*;
use cyberspine_store::RevocationOutcome;

struct Ledger(std::path::PathBuf);

impl Ledger {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("revocations-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let ledger = Self(dir.join("ledger.db"));
        drop(ledger.open());
        ledger
    }

    fn open(&self) -> Store {
        Store::open(&self.0).unwrap()
    }

    fn sql(&self, sql: &str) {
        rusqlite::Connection::open(&self.0)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }

    fn audit(&self) -> Vec<String> {
        let db = rusqlite::Connection::open(&self.0).unwrap();
        db.prepare("SELECT created_at_ms || '/' || action || '/' || subject FROM audit ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn launch(&self) -> Controller {
        Controller::new_with_store(at(0), None, Duration::ZERO, vec![], self.open()).unwrap()
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        std::fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

fn pending(host: &Controller) -> usize {
    host.test_agent()
        .state()
        .unwrap()
        .store
        .pending_revocation_count()
        .unwrap()
}

fn reduce_timeout(host: &mut Controller, t: i64) {
    let next = host
        .settings()
        .import(
            &host.settings().export().replace(
                &format!("timeout_ms={}", 2001 - t),
                &format!("timeout_ms={}", 2000 - t),
            ),
            Consent::Absent,
        )
        .unwrap();
    host.apply_settings(at(t), next, None).unwrap();
}

#[test]
fn startup_and_restart_drain_before_any_settings_request() {
    let ledger = Ledger::new("restart");
    ledger
        .open()
        .enqueue_revocation(0, RevocationOutcome::EmergencyStop)
        .unwrap();
    let mut host = ledger.launch();
    assert_eq!(pending(&host), 0);
    assert_eq!(host.verify_empty_audit_details().unwrap(), 1);
    host.start(at(0));
    let saved = host.policy().lifecycle_snapshot().unwrap();
    drop(host);

    ledger.sql(
        "CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.subject='non_widening'
                BEGIN SELECT RAISE(ABORT,'full'); END;",
    );
    let restart = |time| {
        Controller::restart_with_store(
            at(time),
            None,
            Duration::ZERO,
            vec![],
            saved,
            RestartPolicy::ResumeRunning,
            ledger.open(),
        )
        .unwrap()
    };
    let mut host = restart(1);
    reduce_timeout(&mut host, 1);
    assert_eq!(pending(&host), 1);
    drop(host);

    let mut host = restart(2);
    assert!(host.audit_degraded());
    let wider = host
        .settings()
        .import(
            &host
                .settings()
                .export()
                .replace("limbs=false", "limbs=true"),
            Consent::Explicit,
        )
        .unwrap();
    let proof = host.simulate_review(at(2), &wider).unwrap();
    assert!(matches!(
        host.apply_settings(at(2), wider, Some(proof)),
        Err(Error::Store(_))
    ));
    assert_eq!(pending(&host), 1);
    assert_eq!(host.settings(), &crate::resident::Settings::default());
    host.stop(at(3));
    assert_eq!(pending(&host), 2);
    drop(host);

    ledger.sql("DROP TRIGGER refuse");
    let host = restart(4);
    assert!(!host.audit_degraded());
    assert_eq!(pending(&host), 0);
    assert_eq!(host.verify_empty_audit_details().unwrap(), 3);
    drop(host);
    assert_eq!(
        ledger.audit(),
        [
            "0/emergency_stop/resident",
            "1/settings_applied/non_widening",
            "3/emergency_stop/resident"
        ]
    );
}

#[test]
fn failed_enqueue_keeps_fifo_behind_durable_prefix_and_blocks_grants() {
    let ledger = Ledger::new("fallback");
    ledger.sql("CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.subject='non_widening'
                BEGIN SELECT RAISE(ABORT,'full'); END;
                CREATE TRIGGER fail_once BEFORE INSERT ON pending_revocations WHEN NEW.created_at_ms=2
                BEGIN SELECT RAISE(IGNORE); END;");
    let mut host = ledger.launch();
    host.start(at(0));
    for t in 1..=3 {
        reduce_timeout(&mut host, t);
    }
    assert_eq!(pending(&host), 4);
    assert!(host.audit_degraded());
    host.install_test_store(Store::open_in_memory().unwrap());
    ledger.sql("DROP TRIGGER refuse;
                CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.created_at_ms=2 AND NEW.subject='non_widening'
                BEGIN SELECT RAISE(ABORT,'full'); END;");
    host.install_test_store(ledger.open());
    let wider = crate::resident::Settings::default();
    let proof = host.simulate_review(at(4), &wider).unwrap();
    assert!(matches!(
        host.apply_settings(at(4), wider.clone(), Some(proof)),
        Err(Error::Store(_))
    ));
    assert_eq!(pending(&host), 2);
    assert!(host.audit_degraded());
    assert_eq!(host.settings().local_model().timeout_ms, 1997);
    host.install_test_store(Store::open_in_memory().unwrap());
    ledger.sql("DROP TRIGGER refuse");
    host.install_test_store(ledger.open());
    // Replaying the volatile narrowings advances the revision during apply.
    // The earlier review cannot authorize a grant against the new revision.
    let stale = host.simulate_review(at(5), &wider).unwrap();
    assert!(matches!(
        host.apply_settings(at(5), wider.clone(), Some(stale)),
        Err(Error::Store(_))
    ));
    assert_eq!(host.settings().local_model().timeout_ms, 1997);
    assert!(!host.audit_degraded());
    let proof = host.simulate_review(at(5), &wider).unwrap();
    host.apply_settings(at(5), wider, Some(proof)).unwrap();
    assert!(!host.audit_degraded());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 6);
    drop(host);
    assert_eq!(
        ledger.audit(),
        [
            "1/settings_applied/non_widening",
            "2/revocation_overflow/resident",
            "2/settings_applied/non_widening",
            "3/settings_applied/non_widening",
            "5/settings_rejected/commit_failure",
            "5/settings_applied/confirmed",
        ]
    );
}

#[test]
fn standalone_agent_drains_pending_stop_on_open() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .enqueue_revocation(7, RevocationOutcome::EmergencyStop)
        .unwrap();
    let agent = Agent::new(store, Duration::ZERO).unwrap();
    let state = agent.state().unwrap();
    assert_eq!(state.store.pending_revocation_count().unwrap(), 0);
    assert_eq!(state.store.verify_empty_audit_details().unwrap(), 1);
}

#[test]
fn fallback_is_bounded_and_retries_after_shutdown() {
    let ledger = Ledger::new("overflow");
    ledger.sql("CREATE TRIGGER refuse BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'full'); END;
                CREATE TRIGGER offline BEFORE INSERT ON pending_revocations BEGIN SELECT RAISE(ABORT,'full'); END;");
    let mut host = ledger.launch();
    host.start(at(0));
    for time in 1..=65 {
        reduce_timeout(&mut host, time);
    }
    host.stop(at(66));
    assert_eq!(host.policy().state(), Phase::Stopped);
    assert!(host.audit_degraded());
    assert_eq!(pending(&host), 65);
    drop(host);
    let host = ledger.launch();
    assert!(host.audit_degraded());
    assert_eq!(pending(&host), 65);
    drop(host);
    ledger.sql("DROP TRIGGER refuse");
    let host = ledger.launch();
    assert!(!host.audit_degraded());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 65);
    drop(host);
    let audit = ledger.audit();
    assert_eq!(audit[0], "1/revocation_overflow/resident");
    assert_eq!(audit[1], "3/settings_applied/non_widening");
    assert_eq!(audit[64], "66/emergency_stop/resident");
}

#[test]
fn healthy_audit_flushes_each_narrowing_and_stop_inline() {
    let ledger = Ledger::new("inline");
    let mut host = ledger.launch();
    host.start(at(0));
    reduce_timeout(&mut host, 1);
    assert_eq!(pending(&host), 0);
    assert_eq!(host.verify_empty_audit_details().unwrap(), 1);
    host.stop(at(2));
    assert_eq!(pending(&host), 0);
    assert_eq!(host.verify_empty_audit_details().unwrap(), 2);
    drop(host);
    assert_eq!(
        ledger.audit(),
        [
            "1/settings_applied/non_widening",
            "2/emergency_stop/resident"
        ]
    );
}

#[test]
fn crash_boundaries_keep_access_closed_and_retry_erasure_before_grant() {
    let stages = [
        ("before-enqueue", "CREATE TRIGGER block_primary BEFORE INSERT ON pending_revocations BEGIN SELECT RAISE(ABORT,'offline'); END;
            CREATE TRIGGER block_suffix BEFORE INSERT ON revocation_fallback BEGIN SELECT RAISE(ABORT,'offline'); END;"),
        ("before-purge", ""),
        ("after-purge", "CREATE TRIGGER block_audit BEFORE INSERT ON audit WHEN NEW.subject='non_widening' BEGIN SELECT RAISE(ABORT,'offline'); END;"),
        ("during-flush", "CREATE TRIGGER block_cleanup BEFORE DELETE ON pending_revocations BEGIN SELECT RAISE(IGNORE); END;"),
    ];
    for (stage, fault) in stages {
        let ledger = Ledger::new(stage);
        ledger.sql(fault);
        if matches!(stage, "before-enqueue" | "before-purge") {
            ledger.sql("CREATE TRIGGER block_delete BEFORE DELETE ON events BEGIN SELECT RAISE(IGNORE); END;");
        }
        let mut host = ledger.launch();
        host.register(Power, Box::new(probe(Arc::default())))
            .unwrap();
        host.start(at(0));
        fixture_settings(&mut host);
        host.poll(at(1)).unwrap();
        let enabled = host.settings().clone();
        let disabled = enabled
            .import(
                &enabled.export().replace("power=true", "power=false"),
                Consent::Absent,
            )
            .unwrap();
        host.apply_settings(at(2), disabled, None).unwrap();
        assert!(host.audit_degraded());
        assert!(!host.policy().may_collect(Power));
        let erased = matches!(stage, "after-purge" | "during-flush");
        assert_eq!(
            host.test_agent()
                .state()
                .unwrap()
                .store
                .recent_facts(1)
                .unwrap()
                .is_empty(),
            erased
        );
        drop(host);

        let mut host = ledger.launch();
        host.register(Power, Box::new(probe(Arc::default())))
            .unwrap();
        host.start(at(0));
        assert!(host.audit_degraded());
        assert!(!host.policy().may_collect(Power));
        let proof = host.simulate_review(at(3), &enabled);
        assert!(matches!(
            host.apply_settings(at(3), enabled, proof),
            Err(Error::Store(_))
        ));
        assert!(!host.policy().may_collect(Power));
        drop(host);

        ledger.sql(
            "DROP TRIGGER IF EXISTS block_primary; DROP TRIGGER IF EXISTS block_suffix;
          DROP TRIGGER IF EXISTS block_delete; DROP TRIGGER IF EXISTS block_audit;
          DROP TRIGGER IF EXISTS block_cleanup;",
        );
        let host = ledger.launch();
        assert!(!host.audit_degraded());
        assert_eq!(pending(&host), 0);
        assert!(!host.policy().may_collect(Power));
        assert!(
            host.test_agent()
                .state()
                .unwrap()
                .store
                .recent_facts(1)
                .unwrap()
                .is_empty()
        );
        drop(host);
        let expected = if stage == "before-enqueue" {
            "0/revocation_overflow/resident"
        } else {
            "2/settings_applied/non_widening"
        };
        assert_eq!(
            ledger
                .audit()
                .iter()
                .filter(|r| r.ends_with("non_widening") || r.contains("overflow"))
                .collect::<Vec<_>>(),
            [expected]
        );
    }
}

#[test]
fn status_hides_backlog_without_draining_and_requires_its_own_audit() {
    use crate::resident::Session::Unlocked;
    let ledger = Ledger::new("status");
    // The resident owns an exclusive connection. Install both faults before launch.
    ledger.sql(
        "CREATE TRIGGER refuse BEFORE INSERT ON audit WHEN NEW.subject='non_widening'
            AND (SELECT count(*) FROM audit WHERE subject='resident_status') < 2
            BEGIN SELECT RAISE(ABORT,'offline'); END;
         CREATE TRIGGER deny_read BEFORE INSERT ON audit WHEN NEW.actor='mcp'
            AND NEW.action='context_read' AND NEW.subject='resident_status' AND NEW.created_at_ms=3
            BEGIN SELECT RAISE(ABORT,'audit-canary'); END;",
    );
    let mut host = ledger.launch();
    host.start(at(0));
    reduce_timeout(&mut host, 1);
    for _ in 0..2 {
        let status = host.audited_status(at(1), Unlocked).unwrap();
        assert!(host.audit_degraded());
        assert_eq!(json!(status), json!({"availability":"available"}));
        assert_eq!(pending(&host), 1);
    }
    host.flush_revocations().unwrap();
    let status = host.audited_status(at(2), Unlocked).unwrap();
    assert!(!host.audit_degraded());
    assert_eq!(pending(&host), 0);
    assert_eq!(json!(status), json!({"availability":"available"}));
    assert_eq!(host.verify_empty_audit_details().unwrap(), 4);

    assert!(matches!(
        host.audited_status(at(3), Unlocked),
        Err(Error::Unavailable)
    ));
    assert_eq!(host.verify_audit().unwrap(), 4);
}

#[test]
fn status_refusals_are_byte_identical_to_no_opt_in() {
    use crate::resident::Session::{Locked, Unknown, Unlocked};
    use cyberspine_mcp::resident_status_result;

    let ledger = Ledger::new("status-refusals");
    ledger.sql(
        "CREATE TRIGGER deny_status BEFORE INSERT ON audit
         WHEN NEW.subject='resident_status' AND NEW.created_at_ms=3
         BEGIN SELECT RAISE(ABORT,'audit-canary'); END;",
    );
    let mut host = ledger.launch();
    host.start(at(0));
    let encode = |status| serde_json::to_vec(&resident_status_result(status)).unwrap();
    let unavailable = encode(None);
    for session in [Locked, Unknown] {
        assert_eq!(
            encode(host.audited_status(at(1), session).ok()),
            unavailable
        );
    }
    assert_ne!(
        encode(host.audited_status(at(2), Unlocked).ok()),
        unavailable
    );
    assert_eq!(host.verify_empty_audit_details().unwrap(), 3);
    assert_eq!(
        encode(host.audited_status(at(3), Unlocked).ok()),
        unavailable
    );
    assert_eq!(host.verify_audit().unwrap(), 3);
    // Roll back the clock to enter recovery with a writable audit log.
    assert_eq!(
        encode(host.audited_status(at(1), Unlocked).ok()),
        unavailable
    );
    assert!(host.policy().recovery().is_some());
    assert_eq!(host.verify_empty_audit_details().unwrap(), 4);
}

#[test]
fn coarse_status_refusals_collapse_and_attempts_are_audited_without_details() {
    use crate::resident::Session::{Locked, Unknown, Unlocked};
    use cyberspine_mcp::{Disconnected, coarse_resident_status_result};

    let ledger = Ledger::new("coarse-status-refusals");
    ledger.sql(
        "CREATE TRIGGER deny_coarse_status BEFORE INSERT ON audit
         WHEN NEW.subject='coarse_resident_status' AND NEW.created_at_ms=5
         BEGIN SELECT RAISE(ABORT,'audit-canary'); END;",
    );
    let mut host = ledger.launch();
    let encode = |status| serde_json::to_vec(&coarse_resident_status_result(status)).unwrap();
    let unavailable = encode(Disconnected.coarse_resident_status());
    assert_eq!(
        unavailable,
        encode(host.test_agent().provider().coarse_resident_status())
    );
    assert_eq!(
        unavailable,
        encode(host.audited_coarse_status(at(0), Unlocked, Some(0)))
    );
    host.start(at(0));
    for (tick, session, pending) in [
        (1, Locked, Some(1)),
        (2, Unknown, Some(2)),
        (3, Unlocked, None),
        (5, Unlocked, Some(0)),
    ] {
        assert_eq!(
            encode(host.audited_coarse_status(at(tick), session, pending)),
            unavailable
        );
    }
    assert_ne!(
        encode(host.audited_coarse_status(at(6), Unlocked, Some(0))),
        unavailable
    );

    host.set_sensitive(vec![String::new()]).unwrap();
    assert_eq!(
        encode(host.audited_coarse_status(at(7), Unlocked, Some(0))),
        unavailable
    );
    host.set_sensitive(vec![]).unwrap();
    assert_eq!(
        encode(host.audited_coarse_status(at(4), Unlocked, Some(0))),
        unavailable
    );
    assert!(host.policy().recovery().is_some());

    assert_eq!(host.verify_empty_audit_details().unwrap(), 7);
    drop(host);
    assert_eq!(
        ledger.audit(),
        [0, 1, 2, 3, 6, 7, 4].map(|at| format!("{at}/context_read/coarse_resident_status"))
    );
}
