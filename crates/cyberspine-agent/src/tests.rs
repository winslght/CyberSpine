use super::*;
use cyberspine_cognition::{
    Intent, LocalMindInput, LocalMindOutput, TopBrainRequest, TopBrainResponse,
};
use serde_json::json;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

fn reading(now: i64) -> Fact {
    Fact {
        id: "sample".into(),
        source: "test.power".into(),
        kind: "power".into(),
        observed_at_ms: now,
        valid_until_ms: Some(now + 60_000),
        privacy: PrivacyLevel::Internal,
        availability: Availability::Observed,
        dedupe_key: None,
        payload: json!({"online":true}),
    }
}

struct Probe(SensorDescriptor, Arc<AtomicUsize>);
impl Sensor for Probe {
    fn descriptor(&self) -> &SensorDescriptor {
        &self.0
    }
    fn collect(&mut self, now: i64) -> Result<Vec<Fact>, String> {
        let count = self.1.fetch_add(1, Ordering::SeqCst);
        if count == 0 {
            Ok(vec![reading(now)])
        } else {
            Err("private diagnostic".into())
        }
    }
}

fn probe(calls: Arc<AtomicUsize>) -> Probe {
    Probe(
        SensorDescriptor {
            id: "test.power".into(),
            display_name: "Power".into(),
            capabilities: vec!["power".into()],
            collected_fields: vec!["online".into()],
            never_collected_fields: vec!["title".into()],
            privacy: PrivacyLevel::Internal,
            event_driven: false,
        },
        calls,
    )
}

fn setup(store: Store) -> (Agent, Arc<AtomicUsize>) {
    let mut agent = Agent::new(store, Duration::ZERO).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let sensor = probe(calls.clone());
    agent.register(Box::new(sensor), true).unwrap();
    (agent, calls)
}

struct Quiet;
impl LocalMind for Quiet {
    fn perceive(
        &mut self,
        input: LocalMindInput<'_>,
    ) -> Result<LocalMindOutput, cyberspine_cognition::Error> {
        assert_eq!(input.snapshot.facts.len(), 1);
        assert_eq!(input.snapshot.facts[0].id, "sample");
        Ok(LocalMindOutput {
            summary: "online".into(),
            hypotheses: vec![],
            escalation: None,
            intent: Intent::NoActionAuthority,
        })
    }
}
impl TopBrain for Quiet {
    fn plan(
        &mut self,
        _: TopBrainRequest<'_>,
    ) -> Result<TopBrainResponse, cyberspine_cognition::Error> {
        panic!("quiet ticks must stay local")
    }
}

#[test]
fn ledger_projection_cognition_and_audited_reads_survive_reopen() {
    let path = std::env::temp_dir().join(format!(
        "agent-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let (mut agent, _) = setup(Store::open(&path).unwrap());
    assert_eq!(agent.poll().unwrap(), 1);
    let provider = agent.provider();
    let sample = agent
        .state()
        .unwrap()
        .store
        .recent_facts(1)
        .unwrap()
        .pop()
        .unwrap();
    assert!(!agent.admit(&sample).unwrap());
    assert_eq!(agent.verify_audit().unwrap(), 1);
    agent.tick(&mut Quiet, &mut Quiet).unwrap();
    let snapshot = provider.snapshot().unwrap();
    assert_eq!(snapshot.facts, vec![sample.clone()]);
    assert_eq!(Some(snapshot.valid_until_ms), sample.valid_until_ms);
    assert_eq!(
        provider.sensors().unwrap()[0].availability,
        Availability::Observed
    );
    assert_eq!(agent.verify_audit().unwrap(), 3);
    drop(agent);
    assert!(provider.snapshot().is_none());
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        let reads: String = db.query_row("SELECT group_concat(subject, ',') FROM
            (SELECT subject FROM audit WHERE actor='mcp' AND action='context_read' AND detail_json='null' ORDER BY id)",
            [], |row| row.get(0)).unwrap();
        assert_eq!(reads, "context_snapshot,sensor_status");
    }
    let (agent, _) = setup(Store::open(&path).unwrap());
    assert_eq!(agent.provider().snapshot().unwrap().facts, vec![sample]);
    assert_eq!(agent.verify_audit().unwrap(), 4);
    drop(agent);
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TRIGGER reject_audit BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    }
    let (mut agent, _) = setup(Store::open(&path).unwrap());
    assert!(agent.provider().snapshot().is_none());
    assert!(agent.provider().sensors().is_none());
    let mut other = reading(now_ms().unwrap());
    other.id = "other".into();
    assert!(agent.admit(&other).is_err());
    assert_eq!(
        agent.state().unwrap().store.recent_facts(10).unwrap().len(),
        1
    );
    drop(agent);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn reject_restricted_downgraded_undeclared_and_future_data() {
    let (mut agent, _) = setup(Store::open_in_memory().unwrap());
    let fact = reading(now_ms().unwrap());
    for invalid in [
        Fact {
            privacy: PrivacyLevel::Restricted,
            ..fact.clone()
        },
        Fact {
            privacy: PrivacyLevel::Public,
            ..fact.clone()
        },
        Fact {
            payload: json!({"title":"private"}),
            ..fact.clone()
        },
        Fact {
            kind: "unknown".into(),
            ..fact.clone()
        },
        Fact {
            source: "other".into(),
            ..fact.clone()
        },
        reading(fact.observed_at_ms + 60_000),
        reading(fact.observed_at_ms - 60_000),
    ] {
        assert!(matches!(agent.admit(&invalid), Err(Error::Rejected)));
    }
    assert!(
        agent
            .state()
            .unwrap()
            .store
            .recent_facts(1)
            .unwrap()
            .is_empty()
    );
    assert_eq!(agent.verify_audit().unwrap(), 0);
    agent
        .admit(&Fact {
            privacy: PrivacyLevel::Sensitive,
            ..fact
        })
        .unwrap();
    assert!(agent.provider().snapshot().unwrap().facts.is_empty());
}

#[test]
fn disable_stops_both_paths_and_clears_live_state() {
    let (mut agent, calls) = setup(Store::open_in_memory().unwrap());
    let provider = agent.provider();
    agent.poll().unwrap();
    agent.set_enabled("test.power", false).unwrap();
    assert_eq!(agent.poll().unwrap(), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        agent.admit(&reading(now_ms().unwrap())),
        Err(Error::Rejected)
    ));
    let status = &provider.sensors().unwrap()[0];
    assert!(!status.enabled);
    assert_eq!(status.availability, Availability::Unavailable);
    assert!(provider.snapshot().unwrap().facts.is_empty());
    agent.set_enabled("test.power", true).unwrap();
    assert!(provider.snapshot().unwrap().facts.is_empty());
}

#[test]
fn failures_expiry_and_explicit_unavailability_do_not_resurrect_old_values() {
    let (mut agent, _) = setup(Store::open_in_memory().unwrap());
    let provider = agent.provider();
    agent.poll().unwrap();
    agent.poll().unwrap();
    assert_eq!(
        provider.sensors().unwrap()[0].availability,
        Availability::TemporarilyUnavailable
    );
    assert!(provider.snapshot().unwrap().facts.is_empty());
    let now = now_ms().unwrap();
    let mut fact = reading(now);
    fact.id = "older".into();
    agent.admit(&fact).unwrap();
    fact.id = "missing".into();
    fact.availability = Availability::Unavailable;
    fact.payload = json!({});
    fact.valid_until_ms = Some(now + 30_000);
    agent.admit(&fact).unwrap();
    assert_eq!(
        provider.sensors().unwrap()[0].availability,
        Availability::Unavailable
    );
    assert_eq!(provider.snapshot().unwrap().facts, vec![fact]);
    let state = agent.state().unwrap();
    assert!(state.snapshot(now + 30_000).unwrap().facts.is_empty());
    assert_eq!(
        state.sensors(now + 30_000).unwrap()[0].availability,
        Availability::TemporarilyUnavailable
    );
}

#[test]
fn recheck_existing_heads_and_strip_local_keys_on_every_read() {
    let mut store = Store::open_in_memory().unwrap();
    let now = now_ms().unwrap();
    let mut fact = reading(now);
    fact.privacy = PrivacyLevel::Restricted;
    store.append_fact(&fact).unwrap();
    let (mut agent, _) = setup(store);
    let provider = agent.provider();
    assert!(provider.snapshot().unwrap().facts.is_empty());
    assert_eq!(
        provider.sensors().unwrap()[0].availability,
        Availability::TemporarilyUnavailable
    );
    let mut current = reading(now);
    current.id = "new".into();
    current.dedupe_key = Some("local".into());
    agent.admit(&current).unwrap();
    current.dedupe_key = None;
    for _ in 0..2 {
        assert_eq!(provider.snapshot().unwrap().facts, vec![current.clone()]);
    }
}

mod controller;

struct Ask(&'static str);

impl LocalMind for Ask {
    fn perceive(
        &mut self,
        input: LocalMindInput<'_>,
    ) -> Result<LocalMindOutput, cyberspine_cognition::Error> {
        Ok(LocalMindOutput {
            summary: "state".into(),
            hypotheses: vec![],
            escalation: Some(cyberspine_cognition::Escalation {
                question: self.0.into(),
                evidence_fact_ids: vec![input.snapshot.facts[0].id.clone()],
                confidence_milli: 800,
            }),
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default)]
struct CountingBrain(usize);

impl TopBrain for CountingBrain {
    fn plan(
        &mut self,
        _: TopBrainRequest<'_>,
    ) -> Result<TopBrainResponse, cyberspine_cognition::Error> {
        self.0 += 1;
        Err(cyberspine_cognition::Error::ProviderUnavailable)
    }
}

#[test]
fn blocks_before_provider_and_audits_only_fixed_metadata() {
    let path = std::env::temp_dir().join(format!(
        "disclosure-{}-{}.db",
        std::process::id(),
        now_ms().unwrap()
    ));
    let (mut agent, _) = setup(Store::open(&path).unwrap());
    let provider = agent.provider();
    let now = now_ms().unwrap();
    agent.admit(&reading(now)).unwrap();
    let mut brain = CountingBrain::default();
    for (i, (needle, question)) in [
        ("violet", "Check Bearer fixture?"),
        ("violet", "Check violet?"),
        ("pow", "Check state?"),
    ]
    .into_iter()
    .enumerate()
    {
        agent.set_sensitive(vec![needle.into()]).unwrap();
        let result = agent.tick_at(now + i as i64 * 5000, &mut Ask(question), &mut brain);
        assert!(matches!(
            result,
            Err(Error::Cognition(cyberspine_cognition::Error::Privacy))
        ));
        assert_eq!(brain.0, 0);
    }
    assert!(provider.snapshot().unwrap().facts.is_empty());
    agent.set_sensitive(vec![]).unwrap();
    assert_eq!(provider.snapshot().unwrap().facts.len(), 1);
    assert_eq!(agent.verify_audit().unwrap(), 7);
    drop(agent);
    let db = rusqlite::Connection::open(&path).unwrap();
    let rows: String = db
        .query_row(
            "SELECT group_concat(entry, ',') FROM
        (SELECT actor || '/' || subject || '/' || detail_json AS entry FROM audit
        WHERE action='disclosure_blocked' ORDER BY id)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        rows,
        "agent/top_brain/null,agent/top_brain/null,agent/top_brain/null,mcp/fact_kind/null"
    );

    db.execute_batch(
        "CREATE TRIGGER reject_disclosure BEFORE INSERT ON audit
        WHEN NEW.action LIKE 'disclosure_%' BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    drop(db);
    let (mut agent, _) = setup(Store::open(&path).unwrap());
    let provider = agent.provider();
    agent.set_sensitive(vec!["pow".into()]).unwrap();
    assert!(provider.snapshot().is_none());
    agent.set_sensitive(vec![]).unwrap();
    assert!(matches!(
        agent.tick_at(now + 20000, &mut Ask("Is power available?"), &mut brain),
        Err(Error::Cognition(
            cyberspine_cognition::Error::ProviderUnavailable
        ))
    ));
    assert_eq!(brain.0, 0);
    drop(agent);
    std::fs::remove_file(path).unwrap();
}
