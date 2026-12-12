use super::*;
use crate::{RevocationOutcome, tests::TempDir};

#[test]
fn identical_candidate_after_restart_and_aba_cannot_reuse_review() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let first = Store::open(&path).unwrap();
    let before = first.settings_revision().unwrap();
    drop(first);

    let mut store = Store::open(&path).unwrap();
    let reopened = store.settings_revision().unwrap();
    assert_eq!(reopened.counter, before.counter + 1);
    assert_ne!(reopened.epoch, before.epoch);
    assert!(store.commit_settings_widening(1, before).is_err());
    assert_eq!(store.verify_audit_chain().unwrap(), 0);

    // Synthetic toggle A (off) -> B (on) -> A (off). The candidate
    // "on" has identical bytes and clock on both attempts.
    let candidate = b"synthetic=on";
    let review = (Sha256::digest(candidate), reopened);
    store.commit_settings_widening(1, review.1).unwrap();
    assert!(store.commit_settings_widening(1, review.1).is_err());
    store
        .append_audit(1, "agent", "settings_applied", "non_widening", Value::Null)
        .unwrap();
    let fresh = store.settings_revision().unwrap();
    assert_eq!(fresh.counter, reopened.counter + 2);
    assert_eq!(review.0, Sha256::digest(candidate));
    assert!(store.commit_settings_widening(1, review.1).is_err());
    store.commit_settings_widening(1, fresh).unwrap();
    assert_eq!(store.verify_empty_audit_details().unwrap(), 3);
    drop(store);
    assert_eq!(
        Store::open(path)
            .unwrap()
            .settings_revision()
            .unwrap()
            .counter,
        fresh.counter + 2
    );
}

#[test]
fn damage_never_reseeds_or_blocks_revocation() {
    for damage in [
        "DELETE FROM settings_revision",
        "DROP TABLE settings_revision",
        "UPDATE settings_revision SET counter=0",
        "UPDATE settings_revision SET checksum=zeroblob(32)",
    ] {
        let dir = TempDir::new();
        let path = dir.0.join("ledger");
        let mut store = Store::open(&path).unwrap();
        let old = store.settings_revision().unwrap();
        store.connection.execute_batch(damage).unwrap();
        assert!(store.commit_settings_widening(1, old).is_err());
        drop(store);
        let mut store = Store::open(&path).unwrap();
        assert!(store.settings_revision().is_err());
        assert!(
            store
                .append_audit(2, "agent", "settings_applied", "confirmed", Value::Null)
                .is_err()
        );
        store
            .append_audit(3, "agent", "settings_applied", "non_widening", Value::Null)
            .unwrap();
        store
            .enqueue_revocation(4, RevocationOutcome::EmergencyStop)
            .unwrap();
        drop(store);
        let mut store = Store::open(&path).unwrap();
        assert!(store.settings_revision().is_err());
        assert_eq!(store.flush_revocations().unwrap(), 1);
        assert_eq!(store.verify_empty_audit_details().unwrap(), 2);
    }
}

#[test]
fn rotation_failure_rolls_back_widening_but_queue_remains_writable() {
    let mut store = Store::open_in_memory().unwrap();
    let original = store.settings_revision().unwrap();
    store
        .connection
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE ON settings_revision
         BEGIN SELECT RAISE(ABORT,'full'); END;",
        )
        .unwrap();
    assert!(store.commit_settings_widening(1, original).is_err());
    assert_eq!(store.settings_revision().unwrap(), original);
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
    store
        .enqueue_revocation(2, RevocationOutcome::NonWidening)
        .unwrap();
    assert!(store.settings_revision().is_err());
    assert_eq!(store.flush_revocations().unwrap(), 1);
}

#[test]
fn restored_forks_do_not_share_revision_even_at_same_counter() {
    let dir = TempDir::new();
    let backup = dir.0.join("image");
    let receipt = Store::open_in_memory().unwrap().backup(&backup).unwrap();
    let fork = |name| {
        let path = dir.0.join(name);
        receipt.restore(&backup, &path).unwrap();
        Store::open(path).unwrap()
    };
    let left = fork("left").settings_revision().unwrap();
    let mut right = fork("right");
    assert_eq!(left.counter, right.settings_revision().unwrap().counter);
    assert!(right.commit_settings_widening(1, left).is_err());
}

#[test]
fn exhausted_counter_does_not_wrap_or_prevent_emergency_stop() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let store = Store::open(&path).unwrap();
    let exhausted = SettingsRevision {
        counter: i64::MAX,
        ..store.settings_revision().unwrap()
    };
    store
        .connection
        .execute(
            "UPDATE settings_revision SET counter=?1,checksum=?2",
            params![exhausted.counter, exhausted.checksum()],
        )
        .unwrap();
    drop(store);
    let mut store = Store::open(path).unwrap();
    assert!(store.settings_revision().is_err());
    store
        .append_audit(1, "agent", "emergency_stop", "resident", Value::Null)
        .unwrap();
    assert_eq!(
        SettingsRevision::read(&store.connection).unwrap(),
        exhausted
    );
    assert_eq!(store.verify_empty_audit_details().unwrap(), 1);
}

#[test]
fn v4_migration_seeds_once_and_shared_ledger_does_not_rotate() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let db = Connection::open(&path).unwrap();
    for schema in [
        include_str!("../v1.sql"),
        include_str!("../v2.sql"),
        include_str!("../v3.sql"),
        include_str!("../v4.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    db.execute(
        "INSERT INTO pending_revocations(outcome,created_at_ms) VALUES ('emergency_stop',1)",
        [],
    )
    .unwrap();
    drop(db);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.settings_revision().unwrap().counter, 1);
    drop(store);
    drop(crate::approvals::Ledger::open(&path).unwrap());
    let mut store = Store::open(path).unwrap();
    let revision = store.settings_revision().unwrap();
    assert_eq!(revision.counter, 2);
    assert_eq!(store.flush_revocations().unwrap(), 1);
    assert_eq!(store.settings_revision().unwrap(), revision);
}

#[test]
fn generic_audit_cannot_confirm_even_with_a_healthy_revision() {
    let mut store = Store::open_in_memory().unwrap();
    let original = store.settings_revision().unwrap();
    assert!(
        store
            .append_audit(1, "agent", "settings_applied", "confirmed", Value::Null)
            .is_err()
    );
    assert_eq!(store.settings_revision().unwrap(), original);
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
}
