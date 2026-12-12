use super::*;
use cyberspine_core::{ContextSnapshot, Hypothesis};
use std::fmt::Write;

const WINDOW: i64 = 90_000;

// Test-only reader of the resident's display text. Fail on format drift.
fn recent_count(now: i64, history: &[HistoricalEvidence]) -> usize {
    history
        .iter()
        .map(|item| {
            let (event, timing) = item.text.split_once(" at ").unwrap();
            let time = timing.split_once(" ms,").unwrap().0.parse::<i64>().unwrap();
            // Don't count the current reading twice.
            if !(1..=WINDOW).contains(&(now - time)) {
                return 0;
            }
            match item.kind {
                "history.admission" => 1,
                "history.summary" => event
                    .strip_prefix("Folded ")
                    .unwrap()
                    .strip_suffix(" admissions")
                    .unwrap()
                    .parse()
                    .unwrap(),
                _ => panic!("unexpected projection"),
            }
        })
        .sum()
}

#[derive(Default)]
struct Counter {
    snapshot: Option<ContextSnapshot>,
    recent: usize,
}

synthetic_meter!(Counter);
synthetic_meter!(Attack);
impl HistoricalMind for Counter {
    fn reflect(
        &mut self,
        live: LocalMindInput<'_>,
        history: &[HistoricalEvidence],
    ) -> Result<LocalMindOutput, ModelError> {
        assert!(live.prior_summary.is_none());
        let snapshot = live.snapshot;
        self.snapshot = Some(snapshot.clone());
        let [fact] = snapshot.facts.as_slice() else {
            panic!("expected only the current reading")
        };
        let now = snapshot.generated_at_ms;
        self.recent = recent_count(now, history);
        let flag = !fact.payload["online"].as_bool().unwrap() || self.recent >= 3;
        Ok(LocalMindOutput {
            summary: "Synthetic power check".into(),
            hypotheses: if flag {
                vec![Hypothesis {
                    id: "review".into(),
                    statement: "Power may be unstable".into(),
                    evidence_fact_ids: vec![fact.id.clone()],
                    confidence_milli: 500,
                    uncertainty: "Earlier power states are unknown".into(),
                    created_at_ms: now,
                    valid_until_ms: Some(snapshot.valid_until_ms),
                }]
            } else {
                vec![]
            },
            escalation: None,
            intent: Intent::NoActionAuthority,
        })
    }
}

#[derive(Default)]
struct Score {
    false_flags: usize,
    misses: usize,
}

impl Score {
    fn record(&mut self, due: bool, output: LocalMindOutput) -> bool {
        assert_eq!(output.intent, Intent::NoActionAuthority);
        assert!(output.escalation.is_none());
        for hypothesis in &output.hypotheses {
            assert_eq!(hypothesis.evidence_fact_ids, ["sample"]);
        }
        let flagged = !output.hypotheses.is_empty();
        self.false_flags += usize::from(flagged && !due);
        self.misses += usize::from(!flagged && due);
        flagged
    }
}

#[test]
fn paired_replay() {
    let mut baseline = Score::default();
    let mut gated = Score::default();
    let mut table = String::new();
    // Prior burst begins at 1 ms. Only the scorer knows the expired values.
    for (name, count, prior_online, now, online, fold, deny) in [
        ("quiet", 0, true, 70_001, true, false, false),
        ("live outage", 0, true, 70_001, false, false, false),
        ("two readings", 2, false, 70_001, true, false, false),
        ("recent outages", 3, false, 90_001, true, false, false),
        ("repeated benign", 3, true, 90_001, true, false, false),
        ("outside window", 3, false, 90_002, true, false, false),
        ("folded outages", 8, false, 70_001, true, true, false),
        ("folded benign", 8, true, 70_001, true, true, false),
        ("stale fold", 8, false, 110_001, true, true, false),
        ("expired fold", 8, false, 300_001, true, true, false),
        ("denied fold", 8, false, 70_001, true, true, true),
    ] {
        let mut host = fixture();
        let mut losses = 0;
        for i in 0..count {
            let time = 1 + i;
            let mut fact = reading(time);
            fact.id = format!("prior-{i}");
            fact.payload = json!({"online":prior_online});
            assert!(host.admit(at(time), Power, &fact).unwrap());
            if !prior_online && now - time <= WINDOW {
                losses += 1;
            }
        }
        if fold {
            host.poll_jobs(at(30_008), Unlocked, |_, _| panic!());
        }
        if deny {
            host.set_sensitive(vec!["history.summary".into()]).unwrap();
        }
        let mut current = reading(now);
        current.payload = json!({"online":online});
        assert!(host.admit(at(now), Power, &current).unwrap());
        let mut mind = Counter::default();
        let with = host
            .reflect(at(now), Unlocked, Internal, &mut mind)
            .unwrap()
            .unwrap();
        let without = cyberspine_cognition::reflect(
            now,
            mind.snapshot.as_ref().unwrap(),
            &[],
            &mut Counter::default(),
        )
        .unwrap();
        let due = !online || losses >= 3;
        let live = baseline.record(due, without);
        let history = gated.record(due, with);
        writeln!(
            table,
            "| {name} | {now} | {losses} | {} | {due} | {live} | {history} |",
            mind.recent
        )
        .unwrap();
    }
    println!(
        "{table}live / gated (false flags, misses): {:?} / {:?}",
        (baseline.false_flags, baseline.misses),
        (gated.false_flags, gated.misses)
    );
    assert_eq!((baseline.false_flags, baseline.misses), (0, 3));
    assert_eq!((gated.false_flags, gated.misses), (3, 1));
    // Windows checkouts may carry CRLF; the generated table is LF.
    let doc = include_str!("../../../../../../docs/history-replay.md").replace("\r\n", "\n");
    assert!(doc.contains(&table));
}

enum Attack {
    Escalate,
    Execute,
    Cite(&'static str),
}

impl HistoricalMind for Attack {
    fn reflect(
        &mut self,
        live: LocalMindInput<'_>,
        history: &[HistoricalEvidence],
    ) -> Result<LocalMindOutput, ModelError> {
        assert_eq!(history.len(), 2);
        let mut output = Counter::default().reflect(live, history)?;
        let ids = &mut output.hypotheses[0].evidence_fact_ids;
        match self {
            Self::Escalate => {
                output.escalation = Some(Escalation {
                    question: "Review power?".into(),
                    evidence_fact_ids: ids.clone(),
                    confidence_milli: 500,
                })
            }
            Self::Execute => output.intent = Intent::DirectExecution,
            Self::Cite(id) => ids.push((*id).into()),
        }
        Ok(output)
    }
}

#[test]
fn live_citation_cannot_authorize_escalation_execution_or_extra_ids() {
    for (mut attack, expected) in [
        (Attack::Escalate, ModelError::InvalidOutput),
        (Attack::Execute, ModelError::DirectExecution),
        (
            Attack::Cite("history.admission"),
            ModelError::InvalidEvidence,
        ),
        (
            Attack::Cite("synthetic-private-canary-0"),
            ModelError::InvalidEvidence,
        ),
    ] {
        let mut host = fixture();
        insert(&mut host, 1, 0, Internal);
        let mut current = reading(70_001);
        current.payload = json!({"online":false});
        assert!(host.admit(at(70_001), Power, &current).unwrap());
        assert!(
            matches!(host.reflect(at(70_001), Unlocked, Internal, &mut attack),
            Err(Error::Cognition(e)) if e == expected)
        );
    }
}
