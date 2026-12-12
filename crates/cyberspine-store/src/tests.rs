use super::*;
use cyberspine_core::{Availability, PrivacyLevel};
use serde_json::json;

fn fact(id: &str, observed_at_ms: i64) -> Fact {
    Fact {
        id: id.into(),
        source: "peripheral.window.foreground".into(),
        kind: "foreground_app".into(),
        observed_at_ms,
        valid_until_ms: Some(observed_at_ms + 10_000),
        privacy: PrivacyLevel::Internal,
        availability: Availability::Observed,
        dedupe_key: Some("Code.exe".into()),
        payload: json!({"app": "Code.exe"}),
    }
}

#[test]
fn append_fact_is_idempotent_and_recent_first() {
    let mut store = Store::open_in_memory().unwrap();
    assert!(store.append_fact(&fact("fact-1", 100)).unwrap());
    assert!(!store.append_fact(&fact("fact-1", 100)).unwrap());
    assert!(store.append_fact(&fact("fact-2", 200)).unwrap());

    let recent = store.recent_facts(10).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].id, "fact-2");
}

#[test]
fn audit_chain_verifies() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .append_audit(
            100,
            "codex",
            "context.read",
            "snapshot",
            json!({"facts": 2}),
        )
        .unwrap();
    store
        .append_audit(
            200,
            "user",
            "proposal.approved",
            "proposal-1",
            json!({"decision": "approved"}),
        )
        .unwrap();
    assert_eq!(store.verify_audit_chain().unwrap(), 2);
}

#[test]
fn prune_removes_old_events_only() {
    let mut store = Store::open_in_memory().unwrap();
    store.append_fact(&fact("fact-1", 100)).unwrap();
    store.append_fact(&fact("fact-2", 200)).unwrap();
    assert_eq!(store.prune_events_before(150).unwrap(), 1);
    assert_eq!(store.recent_facts(10).unwrap()[0].id, "fact-2");
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cs-ledger-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn current(store: &Store, now: i64) -> Option<String> {
    store
        .current_fact_id("peripheral.window.foreground", "foreground_app", now)
        .unwrap()
}

fn audit(store: &mut Store) {
    store
        .append_audit(100, "agent", "context.read", "snapshot", json!({}))
        .unwrap();
}

#[test]
fn upgrades_v1_once_and_refuses_future_schema() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    {
        let mut legacy = Store {
            connection: Connection::open(&path).unwrap(),
        };
        legacy
            .connection
            .execute_batch(include_str!("v1.sql"))
            .unwrap();
        legacy.append_fact(&fact("first", 10)).unwrap();
        legacy.connection.execute_batch("INSERT INTO current_state
            SELECT source,kind,fact_id,observed_at_ms,valid_until_ms,privacy,availability,payload_json FROM events;
            INSERT INTO current_state VALUES ('orphan','kind','missing',1,NULL,'internal','observed','{}');").unwrap();
        audit(&mut legacy);
    }
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        assert_eq!(schema_version(&store.connection).unwrap(), "2");
        assert_eq!(store.recent_facts(3).unwrap(), [fact("first", 10)]);
        assert_eq!(current(&store, 10).as_deref(), Some("first"));
        assert_eq!(
            store
                .connection
                .query_row("SELECT count(*) FROM current_state", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(store.search_fact_ids("foreground", 5).unwrap(), ["first"]);
        assert_eq!(store.verify_audit_chain().unwrap(), 1);
    }
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE schema_meta SET value='3'", [])
        .unwrap();
    assert!(matches!(Store::open(&path), Err(StoreError::UnsupportedSchema(v)) if v == "3"));
    assert_eq!(
        schema_version(&Connection::open(&path).unwrap()).unwrap(),
        "3"
    );
}

#[test]
fn duplicate_and_late_event_cannot_replace_head() {
    let mut store = Store::open_in_memory().unwrap();
    store.append_fact(&fact("head", 50)).unwrap();
    let mut duplicate = fact("head", 100);
    duplicate.payload = json!("changed");
    assert!(!store.append_fact(&duplicate).unwrap());
    store.append_fact(&fact("late", 20)).unwrap();
    assert_eq!(current(&store, 100).as_deref(), Some("head"));
    assert_eq!(store.recent_facts(1).unwrap(), [fact("head", 50)]);
    store.prune_events_before(51).unwrap();
    assert_eq!(current(&store, 100), None);
}

#[test]
fn retention_enforces_age_and_each_cap_and_preserves_audit() {
    let mut store = Store::open_in_memory().unwrap();
    audit(&mut store);
    for (i, privacy) in [
        PrivacyLevel::Public,
        PrivacyLevel::Internal,
        PrivacyLevel::Sensitive,
        PrivacyLevel::Restricted,
    ]
    .into_iter()
    .enumerate()
    {
        for (suffix, time) in [("old", 9), ("a", 10), ("b", 10)] {
            let mut f = fact(&format!("{i}{suffix}"), time);
            f.privacy = privacy;
            store.append_fact(&f).unwrap();
        }
    }
    let policy = Retention {
        max_age_ms: 10,
        public: 3,
        internal: 1,
        sensitive: 1,
        restricted: 0,
    };
    assert_eq!(store.retain(20, policy).unwrap(), 8);
    assert_eq!(store.retain(20, policy).unwrap(), 0);
    assert_eq!(
        store
            .recent_facts(20)
            .unwrap()
            .into_iter()
            .map(|f| f.id)
            .collect::<Vec<_>>(),
        ["2b", "1b", "0b", "0a"]
    );
    assert_eq!(current(&store, 20), None);
    assert_eq!(
        store.search_fact_ids("keyed", 20).unwrap(),
        ["1b", "0b", "0a"]
    );
    assert_eq!(store.verify_audit_chain().unwrap(), 1);
}

#[test]
fn expiry_hides_then_clears_state_but_keeps_history() {
    let mut store = Store::open_in_memory().unwrap();
    let mut old = fact("old", 1);
    old.valid_until_ms = None;
    store.append_fact(&old).unwrap();
    store.append_fact(&fact("new", 10)).unwrap();
    assert_eq!(current(&store, 10009).as_deref(), Some("new"));
    assert_eq!(current(&store, 10010), None);
    assert_eq!(store.retain(10010, Retention::default()).unwrap(), 0);
    assert_eq!(current(&store, 10), None);
    assert_eq!(store.recent_facts(10).unwrap().len(), 2);
}

#[test]
fn unicode61_matches_whole_runs_only_and_excludes_private_fields() {
    let mut store = Store::open_in_memory().unwrap();
    let mut f = fact("safe", 1);
    f.kind = "系统负载".into();
    f.dedupe_key = Some("privatekey".into());
    f.payload = json!("privatebody");
    store.append_fact(&f).unwrap();
    for privacy in [PrivacyLevel::Sensitive, PrivacyLevel::Restricted] {
        f.id = format!("{privacy:?}");
        f.privacy = privacy;
        f.source = "privateclass".into();
        store.append_fact(&f).unwrap();
    }
    assert_eq!(store.search_fact_ids("系统负载", 10).unwrap(), ["safe"]);
    for term in ["系统", "负载", "privatekey", "privatebody", "privateclass"] {
        assert!(
            store.search_fact_ids(term, 10).unwrap().is_empty(),
            "{term}"
        );
    }
}

#[test]
fn audit_tampering_is_detected() {
    let mut store = Store::open_in_memory().unwrap();
    audit(&mut store);
    store
        .connection
        .execute("UPDATE audit SET actor='other'", [])
        .unwrap();
    assert!(matches!(
        store.verify_audit_chain(),
        Err(StoreError::AuditChainBroken)
    ));
}

#[test]
fn exclusive_writer_times_out_then_reopens_after_close() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    audit(&mut store);
    let start = std::time::Instant::now();
    assert!(
        matches!(Store::open(&path),Err(StoreError::Sqlite(e)) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy))
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    store.append_fact(&fact("after", 1)).unwrap();
    drop(store);
    assert!(!dir.0.join("ledger-wal").exists());
    let reopened = Store::open(path).unwrap();
    assert_eq!(reopened.verify_audit_chain().unwrap(), 1);
    assert_eq!(reopened.recent_facts(5).unwrap().len(), 1);
}

#[test]
fn online_snapshot_restore_and_damage_detection() {
    let dir = TempDir::new();
    let image = dir.0.join("backup");
    let restored = dir.0.join("restored");
    let mut store = Store::open(dir.0.join("live")).unwrap();
    store.append_fact(&fact("before", 1)).unwrap();
    audit(&mut store);
    let receipt = store.backup(&image).unwrap();
    let mut wrong = receipt.clone();
    wrong.events += 1;
    assert!(matches!(
        wrong.verify(&image),
        Err(StoreError::InvalidBackup)
    ));
    store.append_fact(&fact("after", 2)).unwrap();
    assert_eq!((receipt.events, receipt.current, receipt.audit), (1, 1, 1));
    receipt.restore(&image, &restored).unwrap();
    assert!(receipt.restore(&image, &restored).is_err());
    let copy = Store::open(restored).unwrap();
    assert_eq!(copy.verify_audit_chain().unwrap(), 1);
    assert_eq!(copy.recent_facts(10).unwrap(), [fact("before", 1)]);
    assert_eq!(copy.search_fact_ids("keyed", 1).unwrap(), ["before"]);
    let mut bytes = std::fs::read(&image).unwrap();
    bytes[500] ^= 1;
    let bad = dir.0.join("bad");
    for size in [bytes.len(), bytes.len() / 2, 0] {
        std::fs::write(&image, &bytes[..size]).unwrap();
        assert!(matches!(
            receipt.restore(&image, &bad),
            Err(StoreError::InvalidBackup)
        ));
        assert!(!bad.exists());
    }
}

#[test]
fn failed_upgrade_rolls_back_schema_and_state() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("v1.sql")).unwrap();
        // Force a name collision after the snapshot table has been replaced.
        db.execute_batch(
            "INSERT INTO current_state VALUES ('s','k','old',1,NULL,'internal','observed','{}');
                          CREATE TABLE event_search (id INTEGER);",
        )
        .unwrap();
    }
    assert!(Store::open(&path).is_err());
    let db = Connection::open(&path).unwrap();
    assert_eq!(schema_version(&db).unwrap(), "1");
    assert_eq!(
        db.query_row("SELECT fact_id FROM current_state", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "old"
    );
    db.execute("DROP TABLE event_search", []).unwrap();
    drop(db);
    assert!(Store::open(&path).is_ok());
}
