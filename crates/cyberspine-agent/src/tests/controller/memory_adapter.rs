use super::*;
use crate::memory::{Evidence, MemoryView};
use crate::resident::Session::{self, *};
use PrivacyLevel::*;
use cyberspine_memory::{Authority, Kind};

fn recall(host: &mut Controller, now: i64, level: PrivacyLevel) -> MemoryView {
    host.audited_recall(at(now), Unlocked, level, usize::MAX)
        .unwrap()
}

fn maintain(host: &mut Controller, now: i64, session: Session) {
    assert_eq!(host.poll_jobs(at(now), session, |_, _| panic!()), 0);
}

fn insert(host: &mut Controller, n: usize, privacy: PrivacyLevel) {
    let mut fact = reading(1);
    fact.id = format!("sample-{n}");
    fact.privacy = privacy;
    assert!(host.admit(at(1), Power, &fact).unwrap());
}

#[test]
fn hidden_volume_never_changes_visible_digests_counts_or_summaries() {
    let run = |hidden: usize| {
        let (mut host, _) = running(None);
        for n in 0..hidden {
            insert(&mut host, n, Sensitive);
        }
        assert_eq!(
            recall(&mut host, 1, Internal),
            MemoryView {
                records: vec![],
                degraded: false
            }
        );
        for n in 0..10 {
            insert(&mut host, n, Internal);
        }
        let before = recall(&mut host, 1, Internal);
        maintain(&mut host, 30_001, Unlocked);
        let after = recall(&mut host, 30_001, Internal);
        assert_eq!(after.records.len(), 3);
        (before, after)
    };
    assert_eq!(run(0), run(1));
    assert_eq!(run(0), run(273));
}

#[test]
fn paused_locked_and_unknown_defer_then_one_batch_per_instant() {
    let (mut host, _) = running(None);
    for i in 0..16 {
        insert(&mut host, i, Internal);
    }
    maintain(&mut host, 30_000, Unlocked);
    for mode in [Pause::Full, Pause::Sensing] {
        host.pause(at(30_001), mode);
        maintain(&mut host, 30_001, Unlocked);
        assert!(
            host.audited_recall(at(30_001), Unlocked, Internal, 1)
                .is_err()
        );
        host.resume(at(30_001));
    }
    for session in [Locked, Unknown] {
        maintain(&mut host, 30_001, session);
        assert!(
            host.audited_recall(at(30_001), session, Internal, 1)
                .is_err()
        );
    }
    assert_eq!(recall(&mut host, 30_001, Internal).records.len(), 16);
    maintain(&mut host, 30_001, Unlocked);
    let once = recall(&mut host, 30_001, Internal);
    assert_eq!(once.records.len(), 9);
    assert!(
        matches!(&once.records[0].evidence, Evidence::Summary { counts } if counts[&Kind::Fact] == 8)
    );
    maintain(&mut host, 30_001, Unlocked);
    assert_eq!(once, recall(&mut host, 30_001, Internal));
    maintain(&mut host, 30_002, Unlocked);
    assert_eq!(recall(&mut host, 30_002, Internal).records.len(), 2);
    assert!(recall(&mut host, 300_001, Internal).records.is_empty());
}

#[test]
fn replay_rejection_rotation_limits_and_revocation() {
    let (mut host, _) = running(None);
    assert_eq!(host.poll(at(1)).unwrap(), 1);
    assert!(!host.admit(at(1), Power, &reading(1)).unwrap());
    assert!(host.admit(at(1), CpuLoad, &reading(1)).is_err());
    assert_eq!(recall(&mut host, 1, Internal).records.len(), 1);
    for i in 1..128 {
        insert(&mut host, i, Internal);
    }
    assert_eq!(recall(&mut host, 1, Internal).records.len(), 16);
    for limit in [0, 1, 7] {
        assert_eq!(
            host.audited_recall(at(1), Unlocked, Internal, limit)
                .unwrap()
                .records
                .len(),
            limit
        );
    }
    insert(&mut host, 128, Internal);
    assert_eq!(recall(&mut host, 1, Internal).records.len(), 1);
    configure(&mut host, 1, |s| s.replace("power=true", "power=false"));
    assert!(recall(&mut host, 1, Internal).records.is_empty());
}

#[test]
fn memory_clock_failure_cannot_veto_admission_or_cognition() {
    let (mut agent, _) = setup(Store::open_in_memory().unwrap());
    let mut state = agent.state().unwrap();
    assert!(state.admit(&reading(1), 1).unwrap());
    // Inject a future ledger clock independently of the sensing clock.
    state.memory.maintain(300_001);
    let mut next = reading(2);
    next.id = "second".into();
    assert!(state.admit(&next, 2).unwrap());
    state.memory.maintain(2);
    assert!(!state.memory.view(2, Public, 1).degraded);
    let view = state.memory.view(2, Internal, 1);
    assert!(view.degraded);
    assert!(view.records.is_empty());
    assert_eq!(state.store.verify_empty_audit_details().unwrap(), 2);
    drop(state);
    agent
        .tick_at(2, &mut Mind::default(), &mut Brain::default())
        .unwrap();
}

#[test]
fn sensitive_canary_never_enters_evidence_or_audit_and_failed_commit_is_invisible() {
    const CANARY: &str = "synthetic-title-Z9";
    let path = std::env::temp_dir().join(format!(
        "episode-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let (mut agent, _) = setup(Store::open(&path).unwrap());
    let mut f = reading(1);
    f.privacy = Sensitive;
    f.id = CANARY.into();
    f.payload = json!({"online":CANARY});
    f.dedupe_key = Some(CANARY.into());
    let mut state = agent.state().unwrap();
    assert!(state.admit(&f, 1).unwrap());
    let view = state.memory.view(1, Sensitive, 16);
    assert_eq!(view.records.len(), 1);
    assert!(!format!("{view:?}").contains(CANARY));
    let Evidence::Episode {
        kind: Kind::Fact,
        source: Authority::Sensor,
        digest,
    } = &view.records[0].evidence
    else {
        panic!()
    };
    assert!(
        !digest
            .0
            .windows(CANARY.len())
            .any(|w| w == CANARY.as_bytes())
    );
    // Compare the complete digest as well as its redacted Debug rendering.
    let (mut control, _) = running(None);
    insert(&mut control, 0, Sensitive);
    assert_eq!(view, recall(&mut control, 1, Sensitive));
    drop(state);
    drop(agent);
    let db = rusqlite::Connection::open(&path).unwrap();
    let row: String = db
        .query_row(
            "SELECT actor || '/' || action || '/' || subject || '/' || detail_json FROM audit",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row, "agent/fact_admitted/sensor/null");
    db.execute_batch(
        "CREATE TRIGGER abort_audit BEFORE INSERT ON audit WHEN NEW.action='fact_admitted' BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    drop(db);
    (agent, _) = setup(Store::open(&path).unwrap());
    let mut state = agent.state().unwrap();
    assert!(state.admit(&f, 1).is_err());
    assert!(state.memory.view(1, Sensitive, 16).records.is_empty());
    drop(state);
    drop(agent);
    std::fs::remove_file(path).unwrap();
}
