use cyberspine_ipc::{JudgementBlock, JudgementOutcome, JudgementRound};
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
