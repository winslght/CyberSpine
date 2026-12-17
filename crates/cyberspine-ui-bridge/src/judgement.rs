use cyberspine_ipc::{JudgementBlock, JudgementOutcome, JudgementRound, LocalVerdict};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Judgement {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    at_ms: i64,
    observed: String,
    assessment: String,
    suggestion: Option<&'static str>,
    outcome: JudgementOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    block: Option<JudgementBlock>,
    evidence: Evidence,
}

#[derive(Serialize)]
struct Evidence {
    local: LocalVerdict,
    top_called: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_outcome: Option<JudgementOutcome>,
    observation_coverage: ObservationCoverage,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ObservationCoverage {
    None,
    Partial,
    Complete,
}

impl Judgement {
    pub(crate) fn from_round(round: JudgementRound, version: u32) -> Self {
        Self {
            id: (version >= 2).then(|| round.id.to_string()),
            at_ms: round.at_ms,
            observed: round.observed_text(),
            assessment: round.assessment_text(),
            suggestion: round.suggestion_text(),
            outcome: round.outcome,
            block: round.block,
            evidence: Evidence {
                local: round.local,
                top_called: round.top_called,
                decision_outcome: round.decision_outcome,
                observation_coverage: match round.observations {
                    None => ObservationCoverage::None,
                    Some(seen) => {
                        match (seen.app.is_some(), seen.wifi_connected, seen.on_battery) {
                            (false, None, None) => ObservationCoverage::None,
                            (true, Some(_), Some(_)) => ObservationCoverage::Complete,
                            _ => ObservationCoverage::Partial,
                        }
                    }
                },
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum History {
    Available {
        limit: usize,
        rounds: Vec<Judgement>,
    },
    Unavailable,
    Disconnected,
}

impl History {
    pub(crate) fn available(rounds: Vec<JudgementRound>) -> Self {
        Self::Available {
            limit: cyberspine_ipc::JUDGEMENT_HISTORY_LIMIT,
            rounds: rounds
                .into_iter()
                .map(|round| Judgement::from_round(round, 2))
                .collect(),
        }
    }
}
