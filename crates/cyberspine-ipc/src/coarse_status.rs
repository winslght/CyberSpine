pub use cyberspine_mcp::{
    CoarseResidentStatus, EpisodeKind, PendingProposalCountBucket, ResidentState,
};
use serde::{Deserialize, Serialize};

// Describe the existing projection on the wire without adding a second
// projection or requiring the MCP adapter to deserialize it.
#[derive(Serialize, Deserialize)]
#[serde(remote = "CoarseResidentStatus", deny_unknown_fields)]
pub(super) struct Status {
    #[serde(with = "State")]
    state: ResidentState,
    #[serde(with = "Bucket")]
    pending_proposal_count_bucket: PendingProposalCountBucket,
    #[serde(with = "activity")]
    last_episode_kind: Option<EpisodeKind>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ResidentState", rename_all = "snake_case")]
enum State {
    Running,
    Paused,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PendingProposalCountBucket", rename_all = "snake_case")]
enum Bucket {
    Zero,
    One,
    TwoOrMore,
}

mod activity {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "EpisodeKind", rename_all = "snake_case")]
    enum Kind {
        Fact,
        Hypothesis,
        Proposal,
        Approval,
        ActionResult,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Wire(#[serde(with = "Kind")] EpisodeKind);

    pub(super) fn serialize<S: serde::Serializer>(
        value: &Option<EpisodeKind>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(Wire).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<EpisodeKind>, D::Error> {
        Ok(Option::<Wire>::deserialize(deserializer)?.map(|wire| wire.0))
    }
}
