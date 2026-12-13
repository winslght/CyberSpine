mod replay;

use super::*;
use crate::resident::{MAX_HISTORY_BYTES, MAX_HISTORY_ITEMS, Session::*};
use PrivacyLevel::*;
use cyberspine_cognition::{HistoricalEvidence, HistoricalMind};

fn fixture() -> Controller {
    let mut host = Controller::new(at(0), None, Duration::ZERO, vec![]).unwrap();
    let mut sensor = probe(Arc::new(AtomicUsize::new(0)));
    sensor.0.privacy = Public;
    host.register(Power, Box::new(sensor)).unwrap();
    host.start(at(0));
    fixture_settings(&mut host);
    host
}

fn insert(host: &mut Controller, time: i64, n: usize, privacy: PrivacyLevel) {
    let mut fact = reading(time);
    fact.id = format!("synthetic-private-canary-{n}");
    fact.privacy = privacy;
    fact.payload = json!({"online":"synthetic-private-canary"});
    assert!(host.admit(at(time), Power, &fact).unwrap());
}

fn history(host: &mut Controller, time: i64, level: PrivacyLevel) -> Vec<HistoricalEvidence> {
    host.audited_history(at(time), Unlocked, level).unwrap()
}

#[test]
fn hidden_volume_cannot_change_projection_or_denial_counts() {
    let run = |hidden| {
        let mut host = fixture();
        insert(&mut host, 1, 0, Public);
        for n in 1..=hidden {
            insert(&mut host, 2, n, Internal);
            insert(&mut host, 2, n + hidden, Sensitive);
        }
        host.poll_jobs(at(30_002), Unlocked, |_, _| panic!());
        host.set_sensitive(vec!["Internal".into(), "Sensitive".into()])
            .unwrap();
        let before = host.verify_audit().unwrap();
        let view = history(&mut host, 30_002, Public);
        assert_eq!(view.len(), 1);
        assert_eq!(host.verify_empty_audit_details().unwrap() - before, 1);
        view
    };
    assert_eq!(run(0), run(145));
}

#[test]
fn disclosure_drops_only_denied_items_and_counts_without_payload() {
    let mut host = fixture();
    insert(&mut host, 1, 1, Public);
    insert(&mut host, 1, 2, Internal);
    insert(&mut host, 1, 3, Sensitive);
    let all = history(&mut host, 1, Restricted);
    assert_eq!(all.len(), 2);
    assert!(!format!("{all:?}").contains("synthetic-private-canary"));
    for (needle, denied) in [("Internal", 1), ("history.admission", 2)] {
        host.set_sensitive(vec![needle.into()]).unwrap();
        let before = host.verify_empty_audit_details().unwrap();
        let view = history(&mut host, 1, Internal);
        assert_eq!(view, all[denied..]);
        assert_eq!(
            host.verify_empty_audit_details().unwrap() - before,
            1 + denied
        );
    }
}

#[test]
fn newest_first_then_label_and_original_expiry_even_after_folding() {
    let mut host = fixture();
    for n in 0..8 {
        insert(&mut host, 1, n, Internal);
    }
    host.poll_jobs(at(30_001), Unlocked, |_, _| panic!());
    insert(&mut host, 30_001, 8, Public);
    insert(&mut host, 30_002, 9, Public);
    let items = history(&mut host, 30_002, Internal);
    assert_eq!(items, history(&mut host, 30_002, Internal));
    assert_eq!(items.len(), 3);
    assert!(items[0].text.contains("at 30002 ms"));
    assert_eq!(items[1].kind, "history.summary");
    assert!(items[1].text.contains("Folded 8 admissions"));
    assert!(items[2].text.contains("at 30001 ms"));
    assert_eq!(history(&mut host, 300_000, Internal), items);
    assert_eq!(history(&mut host, 300_001, Internal).len(), 2);
    assert!(history(&mut host, 330_002, Internal).is_empty());
}

#[test]
fn both_budgets_limit_whole_items() {
    for time in [1, 1_800_000_000_000] {
        let mut host = fixture();
        for n in 0..20 {
            insert(&mut host, time, n, Internal);
        }
        let items = history(&mut host, time, Internal);
        let width = items[0].kind.len() + items[0].text.len();
        let capacity = MAX_HISTORY_BYTES / width;
        assert_eq!(time == 1, capacity >= MAX_HISTORY_ITEMS);
        assert_eq!(items.len(), capacity.min(MAX_HISTORY_ITEMS));
        assert!(items.iter().all(|i| i == &items[0]));
    }
}

struct Reflector(Intent, bool);
synthetic_meter!(Reflector);
impl HistoricalMind for Reflector {
    fn reflect(
        &mut self,
        live: LocalMindInput<'_>,
        history: &[HistoricalEvidence],
    ) -> Result<LocalMindOutput, ModelError> {
        assert!(live.snapshot.facts.is_empty());
        assert_eq!(live.snapshot.suppressed_fact_count, 0);
        assert!(live.snapshot.hypotheses.is_empty());
        assert!(live.prior_summary.is_none());
        assert_eq!(history.len(), 1);
        Ok(LocalMindOutput {
            summary: "Historical admission only".into(),
            hypotheses: vec![],
            escalation: self.1.then(|| Escalation {
                question: "Use history?".into(),
                evidence_fact_ids: vec![history[0].kind.into()],
                confidence_milli: 500,
            }),
            intent: self.0,
        })
    }
}

#[test]
fn history_cannot_supply_live_evidence_or_authority() {
    let mut host = fixture();
    insert(&mut host, 1, 1, Public);
    insert(&mut host, 60_001, 2, Internal);
    let output = host
        .reflect(
            at(60_001),
            Unlocked,
            Public,
            &mut Reflector(Intent::NoActionAuthority, false),
        )
        .unwrap()
        .unwrap();
    assert_eq!(output.summary, "Historical admission only");
    for (intent, expected) in [
        (Intent::DirectExecution, ModelError::DirectExecution),
        (Intent::NoActionAuthority, ModelError::InvalidEvidence),
    ] {
        let mut host = fixture();
        insert(&mut host, 1, 1, Public);
        insert(&mut host, 60_001, 2, Internal);
        assert!(
            matches!(host.reflect(at(60_001), Unlocked, Public, &mut Reflector(intent, true)), Err(Error::Cognition(e)) if e == expected)
        );
    }
}

#[test]
fn closed_sessions_skip_recall_and_mind() {
    let mut host = fixture();
    insert(&mut host, 1, 1, Internal);
    let before = host.verify_audit().unwrap();
    for session in [Locked, Unknown, Unlocked] {
        if session == Unlocked {
            host.pause(at(1), Pause::Sensing);
        }
        assert!(
            host.audited_history(at(1), session, Internal)
                .unwrap()
                .is_empty()
        );
        assert!(
            host.reflect(
                at(1),
                session,
                Internal,
                &mut Reflector(Intent::DirectExecution, false)
            )
            .unwrap()
            .is_none()
        );
    }
    assert_eq!(host.verify_audit().unwrap(), before);
}

#[test]
fn audit_contains_only_fixed_fields_and_write_failure_blocks_projection() {
    let path = std::env::temp_dir().join(format!(
        "history-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let mut host = fixture();
    host.install_test_store(Store::open(&path).unwrap());
    insert(&mut host, 1, 1, Internal);
    host.set_sensitive(vec![
        "Sensor admission".into(),
        "synthetic-private-canary".into(),
    ])
    .unwrap();
    assert!(history(&mut host, 1, Internal).is_empty());
    drop(host);
    let db = rusqlite::Connection::open(&path).unwrap();
    let sql = "SELECT actor || '/' || action || '/' || subject || '/' || detail_json FROM audit ORDER BY id";
    let rows: Vec<String> = db
        .prepare(sql)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            "agent/fact_admitted/sensor/null",
            "agent/context_read/memory/null",
            "agent/disclosure_blocked/history_text/null"
        ]
    );
    db.execute_batch(
        "CREATE TRIGGER abort_denial BEFORE INSERT ON audit
         WHEN NEW.action='disclosure_blocked' BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    drop(db);

    let mut host = fixture();
    host.install_test_store(Store::open(&path).unwrap());
    insert(&mut host, 2, 2, Internal);
    host.set_sensitive(vec!["Sensor admission".into()]).unwrap();
    assert!(matches!(
        host.audited_history(at(2), Unlocked, Internal),
        Err(Error::Store(_))
    ));
    drop(host);
    std::fs::remove_file(path).unwrap();
}
