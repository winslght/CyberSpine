pub use cyberspine_ui::escalation_draft::{
    EscalationDraftCategory, EscalationDraftReason, EscalationDraftSummary,
    EscalationDurationBucket,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Supplies the latest local draft summary for the authenticated Ui status read.
pub trait EscalationDraftProvider: Send + Sync {
    fn escalation_draft(&self) -> Option<EscalationDraftSummary>;
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "EscalationDraftCategory", rename_all = "snake_case")]
enum Category {
    Escalate,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "EscalationDraftReason", rename_all = "snake_case")]
enum Reason {
    OfflineSustained,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "EscalationDurationBucket", rename_all = "snake_case")]
enum Duration {
    UnderOneMinute,
    OneMinuteOrMore,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "EscalationDraftSummary", deny_unknown_fields)]
struct Draft {
    #[serde(with = "Category")]
    category: EscalationDraftCategory,
    #[serde(with = "Reason")]
    reason: EscalationDraftReason,
    #[serde(with = "Duration")]
    duration: EscalationDurationBucket,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Wire(#[serde(with = "Draft")] EscalationDraftSummary);

pub(super) fn serialize<S: Serializer>(
    value: &Option<EscalationDraftSummary>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(Wire).serialize(serializer)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<EscalationDraftSummary>, D::Error> {
    Ok(Option::<Wire>::deserialize(deserializer)?.map(|wire| wire.0))
}
