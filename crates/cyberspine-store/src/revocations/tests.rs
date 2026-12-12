use super::RevocationOutcome::*;
use super::*;
use crate::{schema_version, tests::TempDir};

fn audit(store: &Store) -> Vec<(i64, String, String)> {
    let count = store.verify_empty_audit_details().unwrap();
    let records = store
        .connection
        .prepare("SELECT created_at_ms,action,subject FROM audit WHERE actor='agent' ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(records.len(), count);
    records
}

#[test]
fn interrupted_cleanup_replays_identical_records_exactly_once() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    for _ in 0..2 {
        store.enqueue_revocation(7, EmergencyStop).unwrap();
    }
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON pending_revocations
         BEGIN SELECT RAISE(ABORT,'cleanup interrupted'); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert_eq!(audit(&store).len(), 1);
    assert_eq!(store.pending_revocation_count().unwrap(), 2);
    drop(store);

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 2);
    assert_eq!(store.pending_revocation_count().unwrap(), 0);
    drop(store);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 0);
    assert_eq!(
        audit(&store),
        vec![(7, "emergency_stop".into(), "resident".into()); 2]
    );
}

#[test]
fn failed_receipt_rolls_back_only_the_uncommitted_suffix() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    for (time, code) in [(10, Confirmed), (9, NonWidening), (8, EmergencyStop)] {
        store.enqueue_revocation(time, code).unwrap();
    }
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF receipt ON pending_revocations
         WHEN NEW.created_at_ms=9 BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert_eq!(audit(&store).len(), 1);
    assert_eq!(store.pending_revocation_count().unwrap(), 2);
    drop(store);

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 2);
    assert_eq!(
        audit(&store),
        [
            (10, "settings_applied".into(), "confirmed".into()),
            (9, "settings_applied".into(), "non_widening".into()),
            (8, "emergency_stop".into(), "resident".into()),
        ]
    );
}

#[test]
fn overflow_survives_reopen_and_interrupted_marker_cleanup() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    for time in 1..=70 {
        store.enqueue_revocation(time, NonWidening).unwrap();
    }
    assert_eq!(store.pending_revocation_count().unwrap(), 65);
    drop(store);
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(71, NonWidening).unwrap();
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON pending_revocations
         BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert_eq!(
        audit(&store),
        [(1, "revocation_overflow".into(), "resident".into())]
    );
    drop(store);
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(72, NonWidening).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 65);
    let records = audit(&store);
    assert_eq!(
        records[1],
        (8, "revocation_overflow".into(), "resident".into())
    );
    assert_eq!(
        records[2..].iter().map(|r| r.0).collect::<Vec<_>>(),
        (9..=72).collect::<Vec<_>>()
    );
}

#[test]
fn v3_upgrade_preserves_chain_and_pending_survives_retention_and_backup() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let db = Connection::open(&path).unwrap();
    for schema in [
        include_str!("../v1.sql"),
        include_str!("../v2.sql"),
        include_str!("../v3.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    let mut legacy = Store {
        revision: None,
        connection: db,
        limits: Default::default(),
    };
    legacy
        .append_audit(1, "agent", "start", "resident", Value::Null)
        .unwrap();
    drop(legacy);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(schema_version(&store.connection).unwrap(), "6");
    assert_eq!(store.pending_revocation_count().unwrap(), 0);
    store.enqueue_revocation(2, EmergencyStop).unwrap();
    store.prune_events_before(i64::MAX).unwrap();
    store
        .sweep_batch(i64::MAX, Default::default(), Default::default(), 1)
        .unwrap();
    let image = dir.0.join("image");
    let restored = dir.0.join("restored");
    store
        .backup(&image)
        .unwrap()
        .restore(&image, &restored)
        .unwrap();
    let mut copy = Store::open(restored).unwrap();
    assert_eq!(copy.flush_revocations().unwrap(), 1);
    assert_eq!(audit(&copy).len(), 2);
}

#[test]
fn corrupt_suffix_blocks_replay_but_never_gates_narrowing() {
    for damage in [
        "outcome='canary'",
        "detail_json='canary'",
        "receipt='partial'",
        "receipt=printf('%064d',1)",
        "outcome='overflow'",
    ] {
        let dir = TempDir::new();
        let path = dir.0.join("ledger");
        let mut store = Store::open(&path).unwrap();
        store.enqueue_revocation(1, Confirmed).unwrap();
        store.enqueue_revocation(2, NonWidening).unwrap();
        let sql = format!("UPDATE pending_revocations SET {damage} WHERE id=2");
        assert!(store.connection.execute(&sql, []).is_err() || damage.contains("printf"));
        store
            .connection
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        store.connection.execute(&sql, []).unwrap();
        drop(store);
        let mut store = Store::open(&path).unwrap();
        store.enqueue_revocation(3, EmergencyStop).unwrap();
        assert!(store.pending_revocation_count().is_err());
        assert!(
            !store
                .flush_revocations()
                .unwrap_err()
                .to_string()
                .contains("canary")
        );
        assert_eq!(store.verify_audit_chain().unwrap(), 0);
        assert_eq!(store.connection.query_row(
            "SELECT count(*) FROM pending_revocations WHERE created_at_ms=3 AND outcome='emergency_stop'",
            [], |r| r.get::<_,i64>(0)).unwrap(), 1);
    }
}

#[test]
fn partial_row_cannot_look_like_an_empty_queue() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let store = Store::open(&path).unwrap();
    // Simulate damaged constraints without editing the database file.
    store
        .connection
        .execute_batch(
            "DROP TABLE pending_revocations;
         CREATE TABLE pending_revocations(
             id INTEGER PRIMARY KEY, outcome TEXT, created_at_ms INTEGER,
             detail_json TEXT, receipt TEXT DEFAULT ''
         );
         INSERT INTO pending_revocations(outcome) VALUES ('confirmed');",
        )
        .unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(2, EmergencyStop).unwrap();
    assert!(store.pending_revocation_count().is_err());
    assert!(store.flush_revocations().is_err());
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
    store
        .connection
        .execute(
            "UPDATE pending_revocations SET created_at_ms=1 WHERE id=1",
            [],
        )
        .unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 2);
}

#[test]
fn unrelated_receipt_or_broken_chain_cannot_acknowledge_a_record() {
    let mut store = Store::open_in_memory().unwrap();
    let entry = store
        .append_audit(1, "agent", "emergency_stop", "resident", Value::Null)
        .unwrap();
    store.enqueue_revocation(2, EmergencyStop).unwrap();
    store
        .connection
        .execute("UPDATE pending_revocations SET receipt=?1", [entry.hash])
        .unwrap();
    assert!(store.pending_revocation_count().is_err());
    assert!(store.flush_revocations().is_err());
    store
        .connection
        .execute_batch(
            "UPDATE pending_revocations SET receipt='';
         UPDATE audit SET created_at_ms=2;",
        )
        .unwrap();
    store.enqueue_revocation(3, NonWidening).unwrap();
    assert!(matches!(
        store.flush_revocations(),
        Err(StoreError::AuditChainBroken)
    ));
    assert_eq!(store.pending_revocation_count().unwrap(), 2);
}

#[test]
fn committed_head_at_capacity_frees_space_without_a_false_gap() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    for time in 1..=64 {
        store.enqueue_revocation(time, EmergencyStop).unwrap();
    }
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON pending_revocations
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    drop(store);
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(65, EmergencyStop).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 64);
    assert_eq!(
        audit(&store),
        (1..=65)
            .map(|time| (time, "emergency_stop".into(), "resident".into()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn marker_failure_rolls_back_eviction() {
    let mut store = Store::open_in_memory().unwrap();
    for time in 1..=64 {
        store.enqueue_revocation(time, NonWidening).unwrap();
    }
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE INSERT ON pending_revocations
         WHEN NEW.outcome='overflow' BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(store.enqueue_revocation(65, NonWidening).is_err());
    assert_eq!(store.flush_revocations().unwrap(), 64);
    let records = audit(&store);
    assert_eq!(records[0].0, 1);
    assert_eq!(records[63].0, 64);
}

#[test]
fn abandoned_guard_without_any_enqueue_is_a_retryable_gap() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    store.arm_revocation_guard(10, &["test.power"]).unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.pending_revocation_count().unwrap(), 1);
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON revocation_guard
        BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert!(audit(&store).is_empty());
    drop(store);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 1);
    assert_eq!(
        audit(&store),
        [(10, "revocation_overflow".into(), "resident".into())]
    );
}

#[test]
fn fallback_cleanup_failure_rolls_back_only_the_uncommitted_suffix() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(9, NonWidening).unwrap();
    store
        .enqueue_fallback(8, EmergencyStop, Some(8), &Default::default())
        .unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    store.enqueue_revocation(7, NonWidening).unwrap();
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER interrupt BEFORE DELETE ON revocation_fallback
        WHEN OLD.created_at_ms=8 AND OLD.id>0 BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert_eq!(audit(&store).len(), 2);
    drop(store);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 2);
    assert_eq!(
        audit(&store),
        [
            (9, "settings_applied".into(), "non_widening".into()),
            (8, "revocation_overflow".into(), "resident".into()),
            (8, "emergency_stop".into(), "resident".into()),
            (7, "settings_applied".into(), "non_widening".into()),
        ]
    );
}

#[test]
fn new_stop_cannot_overtake_crash_gap_after_old_suffix_drains() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    store.arm_revocation_guard(1, &[]).unwrap();
    store
        .enqueue_fallback(2, NonWidening, Some(2), &Default::default())
        .unwrap();
    drop(store);

    let mut store = Store::open(&path).unwrap();
    store
        .connection
        .execute_batch(
            "CREATE TEMP TRIGGER stall BEFORE DELETE ON revocation_guard
        BEGIN SELECT RAISE(ABORT,'offline'); END;",
        )
        .unwrap();
    assert!(store.flush_revocations().is_err());
    assert_eq!(audit(&store).len(), 2);
    store.enqueue_revocation(2, EmergencyStop).unwrap();
    drop(store);

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 2);
    assert_eq!(
        audit(&store),
        [
            (2, "revocation_overflow".into(), "resident".into()),
            (2, "settings_applied".into(), "non_widening".into()),
            (1, "revocation_overflow".into(), "resident".into()),
            (2, "emergency_stop".into(), "resident".into()),
        ]
    );
}

#[test]
fn v5_upgrade_keeps_pending_prefix_and_rolls_back_on_schema_conflict() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let db = Connection::open(&path).unwrap();
    for schema in [
        include_str!("../v1.sql"),
        include_str!("../v2.sql"),
        include_str!("../v3.sql"),
        include_str!("../v4.sql"),
        include_str!("../v5.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    crate::SettingsRevision::seed(&db).unwrap();
    db.execute_batch(
        "INSERT INTO pending_revocations(outcome,created_at_ms) VALUES('emergency_stop',7);
        CREATE TABLE revocation_sources(conflict TEXT);",
    )
    .unwrap();
    drop(db);
    assert!(Store::open(&path).is_err());
    let db = Connection::open(&path).unwrap();
    assert_eq!(schema_version(&db).unwrap(), "5");
    db.execute_batch("DROP TABLE revocation_sources").unwrap();
    drop(db);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.flush_revocations().unwrap(), 1);
    assert_eq!(
        audit(&store),
        [(7, "emergency_stop".into(), "resident".into())]
    );
}
