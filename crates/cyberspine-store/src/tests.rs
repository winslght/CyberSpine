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
fn current_facts_after_a_position_keep_history_and_allow_same_tick_samples() {
    let mut store = Store::open_in_memory().unwrap();
    let old = fact("before-pause", 100);
    let new = fact("after-resume", 100);
    assert!(store.append_fact(&old).unwrap());
    let position = store.live_position().unwrap();
    assert!(store.current_facts_after(100, position).unwrap().is_empty());
    assert!(store.append_fact(&new).unwrap());
    assert_eq!(
        store.current_facts_after(100, position).unwrap(),
        std::slice::from_ref(&new)
    );
    assert_eq!(store.recent_facts(2).unwrap(), [new, old]);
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
fn null_detail_check_rejects_even_a_valid_chain_with_one_payload() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .append_audit(1, "agent", "first", "sensor", json!(null))
        .unwrap();
    assert_eq!(store.verify_empty_audit_details().unwrap(), 1);
    store
        .append_audit(
            2,
            "agent",
            "second",
            "sensor",
            json!({"value": "private-canary"}),
        )
        .unwrap();
    store
        .append_audit(3, "agent", "third", "sensor", json!(null))
        .unwrap();
    assert_eq!(store.verify_audit_chain().unwrap(), 3);
    assert!(store.verify_empty_audit_details().is_err());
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

pub(super) struct TempDir(pub(super) std::path::PathBuf);

impl TempDir {
    pub(super) fn new() -> Self {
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
            revision: None,
            connection: Connection::open(&path).unwrap(),
            limits: Default::default(),
        };
        legacy
            .connection
            .execute_batch(include_str!("v1.sql"))
            .unwrap();
        legacy.connection.execute(
            "INSERT INTO events VALUES (1,'first','peripheral.window.foreground','foreground_app',
                10,10010,'internal','observed','Code.exe',?1)",
            [fact("first", 10).payload.to_string()],
        ).unwrap();
        legacy.connection.execute_batch("INSERT INTO current_state
            SELECT source,kind,fact_id,observed_at_ms,valid_until_ms,privacy,availability,payload_json FROM events;
            INSERT INTO current_state VALUES ('orphan','kind','missing',1,NULL,'internal','observed','{}');").unwrap();
        audit(&mut legacy);
    }
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        assert_eq!(schema_version(&store.connection).unwrap(), "6");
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
        .execute("UPDATE schema_meta SET value='7'", [])
        .unwrap();
    assert!(matches!(Store::open(&path), Err(StoreError::UnsupportedSchema(v)) if v == "7"));
    assert_eq!(
        schema_version(&Connection::open(&path).unwrap()).unwrap(),
        "7"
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
        ["1b", "0b", "0a"]
    );
    assert_eq!(current(&store, 20), None);
    assert_eq!(
        store.search_fact_ids("keyed", 20).unwrap(),
        ["1b", "0b", "0a"]
    );
    assert_eq!(store.verify_audit_chain().unwrap(), 5);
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

fn marker_count(store: &Store) -> i64 {
    store
        .connection
        .query_row("SELECT count(*) FROM private_markers", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn private_defaults_omit_envelope_from_database_wal_backup_and_audit() {
    let dir = TempDir::new();
    let path = dir.0.join("ledger");
    let mut store = Store::open(&path).unwrap();
    store.append_fact(&fact("head", 9)).unwrap();
    let mut f = fact("hiddenID", 10);
    f.payload = json!("hiddenBody");
    f.dedupe_key = Some("hiddenKey".into());
    f.privacy = PrivacyLevel::Sensitive;
    store.append_audited_fact(&f, 11).unwrap();
    assert_eq!(current(&store, 11), None);
    store.append_fact(&f).unwrap();
    f.privacy = PrivacyLevel::Restricted;
    f.source = "hiddenSource".into();
    f.kind = "hiddenKind".into();
    store
        .append_fact_with_storage(&f, Some(12), SensitiveStorage::AllowPlaintext)
        .unwrap();
    assert_eq!(marker_count(&store), 3);
    assert_eq!(store.recent_facts(10).unwrap(), [fact("head", 9)]);
    assert!(store.current_facts(11).unwrap().is_empty());
    let image = dir.0.join("image");
    let receipt = store.backup(&image).unwrap();
    assert_eq!((receipt.events, receipt.current, receipt.audit), (1, 0, 2));
    for file in [&path, &dir.0.join("ledger-wal"), &image] {
        assert!(
            !std::fs::read(file)
                .unwrap()
                .windows(6)
                .any(|w| w == b"hidden")
        );
    }
    drop(store);
    assert_eq!(marker_count(&Store::open(path).unwrap()), 3);
}

#[test]
fn class_ttl_is_strict_and_shared_cap_counts_opted_in_sensitive_events() {
    let mut store = Store::open_in_memory().unwrap();
    let mut f = fact("explicit", 9);
    f.privacy = PrivacyLevel::Sensitive;
    store
        .append_fact_with_storage(&f, None, SensitiveStorage::AllowPlaintext)
        .unwrap();
    assert_eq!(store.recent_facts(1).unwrap(), [f.clone()]);
    assert!(store.search_fact_ids("foreground", 1).unwrap().is_empty());
    f.observed_at_ms = 10;
    store.append_fact(&f).unwrap();
    let ttls = Ttls {
        sensitive: 10,
        ..Default::default()
    };
    let policy = Retention::default();
    assert_eq!(store.sweep_batch(19, policy, ttls, 2).unwrap(), 0);
    let capped = Retention {
        sensitive: 1,
        ..policy
    };
    assert_eq!(store.sweep_batch(19, capped, ttls, 2).unwrap(), 1);
    assert!(store.recent_facts(1).unwrap().is_empty());
    assert_eq!(store.sweep_batch(20, policy, ttls, 2).unwrap(), 0);
    assert_eq!(store.sweep_batch(21, policy, ttls, 2).unwrap(), 1);
    assert_eq!(store.sweep_batch(21, policy, ttls, 2).unwrap(), 0);
    assert_eq!(store.verify_audit_chain().unwrap(), 2);
    let detail:String = store.connection.query_row(
        "SELECT detail_json FROM audit WHERE action='retention_sweep' AND subject='sensitive' ORDER BY id DESC LIMIT 1",
        [], |r| r.get(0)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&detail).unwrap(),
        json!({"count":1,"cutoff_ms":11})
    );
}

#[test]
fn batch_budget_spans_classes_and_failed_audit_rolls_back_all_deletes() {
    let mut store = Store::open_in_memory().unwrap();
    let mut f = fact("marker", 1);
    f.privacy = PrivacyLevel::Restricted;
    store.append_fact(&f).unwrap();
    for n in 0..257 {
        store.append_fact(&fact(&n.to_string(), 1)).unwrap();
    }
    let policy = Retention {
        max_age_ms: 0,
        ..Default::default()
    };
    let sweep = |s: &mut Store, limit| s.sweep_batch(2, policy, Ttls::default(), limit);
    assert!(sweep(&mut store, 0).is_err());
    assert!(sweep(&mut store, 257).is_err());
    assert!(
        store
            .append_audit(2, "store", retention::ACTION, "internal", Value::Null)
            .is_err()
    );
    store
        .connection
        .execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON audit
        WHEN NEW.subject='internal' BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(sweep(&mut store, 256).is_err());
    assert_eq!(marker_count(&store), 1);
    assert_eq!(store.search_fact_ids("keyed", 300).unwrap().len(), 257);
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
    store
        .connection
        .execute_batch("DROP TRIGGER reject")
        .unwrap();
    assert_eq!(sweep(&mut store, 256).unwrap(), 256);
    assert_eq!(marker_count(&store), 0);
    assert_eq!(store.recent_facts(300).unwrap().len(), 2);
    assert_eq!(sweep(&mut store, 256).unwrap(), 2);
    assert_eq!(sweep(&mut store, 256).unwrap(), 0);
    assert_eq!(store.verify_audit_chain().unwrap(), 3);
}

#[test]
fn legacy_private_or_unknown_rows_refuse_upgrade_without_data_loss() {
    for privacy in ["sensitive", "restricted", "unknown"] {
        let dir = TempDir::new();
        let path = dir.0.join("legacy");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("v1.sql")).unwrap();
        db.execute_batch(include_str!("v2.sql")).unwrap();
        db.execute(
            "INSERT INTO events VALUES (1,'id','s','k',1,NULL,?1,'observed',NULL,'{}')",
            [privacy],
        )
        .unwrap();
        drop(db);
        assert!(Store::open(&path).is_err());
        let db = Connection::open(path).unwrap();
        assert_eq!(schema_version(&db).unwrap(), "2");
        assert_eq!(
            db.query_row("SELECT privacy FROM events", [], |r| r.get::<_, String>(0))
                .unwrap(),
            privacy
        );
    }
}

#[test]
fn corrupt_metadata_blocks_open_and_sweep_without_partial_success() {
    for damage in [
        "UPDATE events SET privacy='sensitive'",
        "UPDATE events SET privacy='unknown'",
        "UPDATE private_markers SET observed_at_ms='bad'",
        "UPDATE private_markers SET length_bucket=-1",
    ] {
        let dir = TempDir::new();
        let path = dir.0.join("ledger");
        let mut store = Store::open(&path).unwrap();
        store.append_fact(&fact("one", 1)).unwrap();
        let mut f = fact("two", 2);
        f.kind = "other".into();
        f.privacy = PrivacyLevel::Restricted;
        store.append_fact(&f).unwrap();
        store
            .connection
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        store.connection.execute(damage, []).unwrap();
        if damage.starts_with("UPDATE events") {
            assert!(store.recent_facts(1).unwrap().is_empty());
            assert!(store.current_facts(2).unwrap().is_empty());
            assert_eq!(current(&store, 2), None);
            assert!(store.search_fact_ids("keyed", 1).unwrap().is_empty());
        }
        assert!(store.prune_events_before(10).is_err());
        assert_eq!(marker_count(&store), 1);
        assert_eq!(store.verify_audit_chain().unwrap(), 0);
        drop(store);
        assert!(Store::open(path).is_err());
    }
}

#[test]
fn admission_limits_include_markers_and_allow_audited_cleanup() {
    let mut store = Store::open_in_memory().unwrap();
    let mut f = fact("marker", 1);
    f.privacy = PrivacyLevel::Sensitive;
    store.append_fact(&f).unwrap();
    store.set_write_limits(WriteLimits {
        max_rows: Some(1),
        max_bytes: None,
    });
    assert!(matches!(
        store.append_audited_fact(&f, 2),
        Err(StoreError::CircuitOpen(Limit::Rows))
    ));
    store.set_write_limits(WriteLimits {
        max_rows: None,
        max_bytes: Some(1),
    });
    assert!(matches!(
        store.append_fact(&f),
        Err(StoreError::CircuitOpen(Limit::Bytes))
    ));
    assert_eq!(store.prune_events_before(2).unwrap(), 1);
    assert_eq!(store.verify_audit_chain().unwrap(), 1);
}

#[test]
fn unreadable_fact_does_not_echo_stored_values_or_return_partial_history() {
    let mut store = Store::open_in_memory().unwrap();
    store.append_fact(&fact("old", 1)).unwrap();
    store.append_fact(&fact("new", 2)).unwrap();
    for column in ["availability", "payload_json"] {
        store
            .connection
            .execute(
                &format!("UPDATE events SET {column}='privateValue' WHERE fact_id='old'"),
                [],
            )
            .unwrap();
        let error = store.recent_facts(2).unwrap_err();
        assert!(!format!("{error:?}").contains("privateValue"));
        store
            .connection
            .execute("UPDATE events SET availability='observed'", [])
            .unwrap();
    }
}

#[test]
fn ignored_marker_insert_rolls_back_head_invalidation() {
    let mut store = Store::open_in_memory().unwrap();
    store.append_fact(&fact("head", 1)).unwrap();
    store.connection.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON private_markers BEGIN SELECT RAISE(IGNORE); END;").unwrap();
    let mut f = fact("new", 2);
    f.privacy = PrivacyLevel::Sensitive;
    assert!(store.append_audited_fact(&f, 2).is_err());
    assert_eq!(current(&store, 2).as_deref(), Some("head"));
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
}

#[test]
fn sensitive_snapshot_round_trip_only_exports_typed_metadata() {
    let dir = TempDir::new();
    let live = dir.0.join("live");
    let image = dir.0.join("snapshot");
    let fresh = dir.0.join("fresh");
    let mut store = Store::open(&live).unwrap();
    let mut f = fact("canary-id", 11);
    f.source = "canary-source".into();
    f.kind = "canary-kind".into();
    f.payload = json!("canary-body");
    f.dedupe_key = Some("canary-key".into());
    f.privacy = PrivacyLevel::Sensitive;
    store
        .append_fact_with_storage(&f, Some(12), SensitiveStorage::AllowPlaintext)
        .unwrap();
    f.privacy = PrivacyLevel::Restricted;
    store.append_audited_fact(&f, 13).unwrap();
    store
        .append_audit(14, "canary", "canary", "canary", json!("canary-detail"))
        .unwrap();
    let receipt = store.backup(&image).unwrap();
    assert_eq!(receipt.markers, Some(1));
    let mut wrong = receipt.clone();
    wrong.markers = Some(0);
    assert!(matches!(
        wrong.restore(&image, &fresh),
        Err(StoreError::InvalidBackup)
    ));
    assert!(!fresh.exists());
    assert!(receipt.restore(&image, &live).is_err());
    assert!(store.backup(&image).is_err());
    assert_eq!(store.verify_audit_chain().unwrap(), 3);
    receipt.restore(&image, &fresh).unwrap();
    let copy = Store::open(&fresh).unwrap();
    assert_eq!(
        copy.recent_facts(1).unwrap()[0].payload,
        json!("canary-body")
    );
    let rows = copy.export_summary().unwrap();
    assert_eq!(rows, store.export_summary().unwrap());
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].label, Some(PrivacyLevel::Sensitive));
    assert_eq!(rows[1].category, SummaryCategory::PrivateMarker);
    assert_eq!(rows[1].label, Some(PrivacyLevel::Restricted));
    assert_eq!(
        rows[2],
        SummaryRow {
            category: SummaryCategory::Audit,
            label: None,
            count: 3,
            first_ms: 12,
            last_ms: 14
        }
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("canary"));
}

#[test]
fn failed_vacuum_does_not_publish_and_stale_sidecars_block_restore() {
    let dir = TempDir::new();
    let path = dir.0.join("image");
    let store = Store::open_in_memory().unwrap();
    // SQLite refuses VACUUM inside a transaction, after staging has started.
    let tx = store.connection.unchecked_transaction().unwrap();
    assert!(matches!(store.backup(&path), Err(StoreError::Sqlite(_))));
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    tx.rollback().unwrap();
    let receipt = store.backup(&path).unwrap();
    let dest = dir.0.join("dest");
    std::fs::write(dir.0.join("dest-wal"), b"stale").unwrap();
    assert!(matches!(
        receipt.restore(&path, &dest),
        Err(StoreError::InvalidBackup)
    ));
    assert!(!dest.exists());
}

#[test]
fn purge_respects_label_half_open_range_and_shared_limit() {
    let mut store = Store::open_in_memory().unwrap();
    let label = PrivacyLevel::Sensitive;
    let mut f = fact("private", 10);
    f.privacy = label;
    store
        .append_fact_with_storage(&f, Some(20), SensitiveStorage::AllowPlaintext)
        .unwrap();
    for time in [9, 10, 11, 12] {
        f.observed_at_ms = time;
        store.append_fact(&f).unwrap();
    }
    f.privacy = PrivacyLevel::Restricted;
    f.observed_at_ms = 11;
    store.append_fact(&f).unwrap();
    store.append_fact(&fact("keep", 11)).unwrap();
    for limit in [0, 257] {
        assert!(store.purge_batch(21, label, 10..12, limit).is_err());
    }
    assert!(store.purge_batch(21, label, 10..10, 1).is_err());
    assert!(
        store
            .append_audit(21, "store", "observation_purge", "sensitive", json!({}))
            .is_err()
    );
    assert_eq!(store.purge_batch(21, label, 10..12, 2).unwrap(), 2);
    assert_eq!(marker_count(&store), 4);
    assert_eq!(store.recent_facts(10).unwrap(), [fact("keep", 11)]);
    assert_eq!(store.purge_batch(22, label, 10..12, 2).unwrap(), 1);
    assert_eq!(store.purge_batch(23, label, 10..12, 2).unwrap(), 0);
    assert_eq!(store.verify_audit_chain().unwrap(), 3);
    let rows = store.export_summary().unwrap();
    assert!(rows.contains(&SummaryRow {
        category: SummaryCategory::PrivateMarker,
        label: Some(label),
        count: 2,
        first_ms: 9,
        last_ms: 12
    }));
    assert_eq!(marker_count(&store), 3);
    let detail: String = store
        .connection
        .query_row(
            "SELECT detail_json FROM audit WHERE action='observation_purge'
             AND subject='sensitive' ORDER BY id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&detail).unwrap(),
        json!({"count":2,"start_ms":10,"end_exclusive_ms":12})
    );
}

#[test]
fn purge_is_atomic_with_head_search_and_audit() {
    let mut store = Store::open_in_memory().unwrap();
    store.append_audited_fact(&fact("target", 5), 6).unwrap();
    store
        .connection
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'stop'); END;",
        )
        .unwrap();
    assert!(
        store
            .purge_batch(7, PrivacyLevel::Internal, 5..6, 1)
            .is_err()
    );
    assert_eq!(current(&store, 7).as_deref(), Some("target"));
    assert_eq!(store.search_fact_ids("keyed", 1).unwrap(), ["target"]);
    assert_eq!(store.verify_audit_chain().unwrap(), 1);
    store
        .connection
        .execute_batch("DROP TRIGGER refuse")
        .unwrap();
    assert_eq!(
        store
            .purge_batch(7, PrivacyLevel::Internal, 5..6, 1)
            .unwrap(),
        1
    );
    assert_eq!(current(&store, 7), None);
    assert!(store.search_fact_ids("keyed", 1).unwrap().is_empty());
    assert_eq!(store.verify_audit_chain().unwrap(), 2);
}

#[test]
fn recomputed_digest_does_not_hide_broken_chain_or_malformed_database() {
    let dir = TempDir::new();
    let image = dir.0.join("image");
    let target = dir.0.join("target");
    let mut store = Store::open_in_memory().unwrap();
    audit(&mut store);
    let mut receipt = store.backup(&image).unwrap();
    Connection::open(&image)
        .unwrap()
        .execute("UPDATE audit SET actor='modified'", [])
        .unwrap();
    for malformed in [false, true] {
        if malformed {
            std::fs::write(&image, b"invalid sqlite").unwrap();
        }
        receipt.sha256 = hex_digest(&Sha256::digest(std::fs::read(&image).unwrap()));
        assert!(matches!(
            receipt.restore(&image, &target),
            Err(StoreError::InvalidBackup)
        ));
        assert!(!target.exists());
    }
}

#[test]
fn source_revocation_removes_all_versions_search_and_unattributed_markers() {
    let mut store = Store::open_in_memory().unwrap();
    let source = fact("first", 1);
    let mut other = fact("other", 3);
    other.source = "other".into();
    let mut private = fact("private", 4);
    private.privacy = PrivacyLevel::Sensitive;
    for item in [&source, &fact("second", 2), &other, &private] {
        store.append_audited_fact(item, 4).unwrap();
    }
    store.purge_cached_source(&source.source).unwrap();
    assert_eq!(store.current_facts(5).unwrap(), [other.clone()]);
    assert_eq!(store.recent_facts(5).unwrap(), [other]);
    let counts: (i64, i64) = store
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM event_search), (SELECT count(*) FROM private_markers)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (1, 0));
    assert_eq!(store.verify_empty_audit_details().unwrap(), 4);
}
