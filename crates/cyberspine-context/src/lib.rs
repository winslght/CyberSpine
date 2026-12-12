//! Deterministic sensory gating and context projection.
//!
//! Phase one deliberately uses rules and measurements, not a local model.
//! Every suppression is counted so the UI and audit layer can explain why raw
//! signals did not reach a top-level agent.

use cyberspine_core::{ContextSnapshot, Fact, Hypothesis, PrivacyLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateConfig {
    pub privacy_ceiling: PrivacyLevel,
    pub max_facts: usize,
    pub dedupe_window_ms: i64,
    pub snapshot_ttl_ms: i64,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            privacy_ceiling: PrivacyLevel::Internal,
            max_facts: 64,
            dedupe_window_ms: 30_000,
            snapshot_ttl_ms: 60_000,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateStats {
    pub received: usize,
    pub emitted: usize,
    pub expired: usize,
    pub privacy_blocked: usize,
    pub duplicate: usize,
    pub truncated: usize,
    pub invalid: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateOutcome {
    pub snapshot: ContextSnapshot,
    pub stats: GateStats,
}

#[derive(Debug, Clone)]
pub struct SensoryGate {
    config: GateConfig,
    last_emitted_by_key: BTreeMap<String, TimestampMs>,
}

impl SensoryGate {
    pub fn new(config: GateConfig) -> Self {
        Self {
            config,
            last_emitted_by_key: BTreeMap::new(),
        }
    }

    pub fn project(
        &mut self,
        mut facts: Vec<Fact>,
        hypotheses: Vec<Hypothesis>,
        now_ms: TimestampMs,
    ) -> GateOutcome {
        let mut stats = GateStats {
            received: facts.len(),
            ..GateStats::default()
        };

        facts.sort_by(|left, right| {
            right
                .observed_at_ms
                .cmp(&left.observed_at_ms)
                .then_with(|| left.id.cmp(&right.id))
        });

        let mut emitted = Vec::new();
        let mut emitted_keys = BTreeSet::new();

        for fact in facts {
            if fact.validate().is_err() {
                stats.invalid += 1;
                continue;
            }
            if fact.is_expired_at(now_ms) {
                stats.expired += 1;
                continue;
            }
            if !fact.privacy.may_enter_context(self.config.privacy_ceiling) {
                stats.privacy_blocked += 1;
                continue;
            }

            let key = dedupe_key(&fact);
            if emitted_keys.contains(&key) {
                stats.duplicate += 1;
                continue;
            }
            if let Some(last_emitted_at) = self.last_emitted_by_key.get(&key)
                && now_ms.saturating_sub(*last_emitted_at) < self.config.dedupe_window_ms
                && fact.observed_at_ms <= *last_emitted_at
            {
                stats.duplicate += 1;
                continue;
            }

            if emitted.len() >= self.config.max_facts {
                stats.truncated += 1;
                continue;
            }

            emitted_keys.insert(key.clone());
            self.last_emitted_by_key.insert(key, fact.observed_at_ms);
            emitted.push(fact);
        }

        let emitted_fact_ids: BTreeSet<&str> =
            emitted.iter().map(|fact| fact.id.as_str()).collect();
        let hypotheses = hypotheses
            .into_iter()
            .filter(|hypothesis| hypothesis.validate().is_ok())
            .filter(|hypothesis| {
                hypothesis
                    .valid_until_ms
                    .is_none_or(|valid_until| now_ms < valid_until)
            })
            .filter(|hypothesis| {
                hypothesis
                    .evidence_fact_ids
                    .iter()
                    .all(|id| emitted_fact_ids.contains(id.as_str()))
            })
            .collect::<Vec<_>>();

        stats.emitted = emitted.len();
        let suppressed_fact_count = stats.received.saturating_sub(stats.emitted);

        GateOutcome {
            snapshot: ContextSnapshot {
                generated_at_ms: now_ms,
                valid_until_ms: now_ms.saturating_add(self.config.snapshot_ttl_ms),
                facts: emitted,
                hypotheses,
                suppressed_fact_count,
            },
            stats,
        }
    }
}

fn dedupe_key(fact: &Fact) -> String {
    match &fact.dedupe_key {
        Some(dedupe_key) => format!("{}:{}:{}", fact.source, fact.kind, dedupe_key),
        None => format!("{}:{}:{}", fact.source, fact.kind, fact.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_core::Availability;
    use serde_json::json;

    fn fact(id: &str, observed_at_ms: i64, privacy: PrivacyLevel) -> Fact {
        Fact {
            id: id.into(),
            source: "peripheral.window.foreground".into(),
            kind: "foreground_app".into(),
            observed_at_ms,
            valid_until_ms: Some(observed_at_ms + 10_000),
            privacy,
            availability: Availability::Observed,
            dedupe_key: Some("Code.exe".into()),
            payload: json!({"app": "Code.exe"}),
        }
    }

    #[test]
    fn gate_blocks_restricted_and_deduplicates() {
        let mut gate = SensoryGate::new(GateConfig::default());
        let outcome = gate.project(
            vec![
                fact("fact-1", 1_000, PrivacyLevel::Internal),
                fact("fact-2", 900, PrivacyLevel::Internal),
                fact("fact-3", 1_100, PrivacyLevel::Restricted),
            ],
            vec![],
            1_200,
        );
        assert_eq!(outcome.snapshot.facts.len(), 1);
        assert_eq!(outcome.snapshot.facts[0].id, "fact-1");
        assert_eq!(outcome.stats.duplicate, 1);
        assert_eq!(outcome.stats.privacy_blocked, 1);
        assert_eq!(outcome.snapshot.suppressed_fact_count, 2);
    }

    #[test]
    fn hypothesis_needs_emitted_evidence() {
        let mut gate = SensoryGate::new(GateConfig::default());
        let hypothesis = Hypothesis {
            id: "hyp-1".into(),
            statement: "The user may be coding".into(),
            evidence_fact_ids: vec!["fact-1".into(), "private".into()],
            confidence_milli: 600,
            uncertainty: "Foreground app alone is weak evidence".into(),
            created_at_ms: 1_000,
            valid_until_ms: Some(5_000),
        };
        let outcome = gate.project(
            vec![
                fact("fact-1", 1_000, PrivacyLevel::Internal),
                fact("private", 1_000, PrivacyLevel::Restricted),
            ],
            vec![hypothesis],
            1_200,
        );
        assert!(outcome.snapshot.hypotheses.is_empty());
    }
}
