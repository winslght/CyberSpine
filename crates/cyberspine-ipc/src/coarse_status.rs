pub use cyberspine_mcp::{
    CoarseResidentStatus, EpisodeKind, PendingProposalCountBucket, ResidentState,
};
pub use cyberspine_ui::resident_status::{DraftAbsenceReason, PerceptionFreshness};
pub use cyberspine_ui::situation::SituationStatus;
use serde::{Deserialize, Serialize};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

use crate::escalation_draft::{self, EscalationDraftSummary};

pub(super) const METHOD: &str = "coarse_resident_status";
pub(super) const MAX_RESPONSE: usize = 512;

/// Supplies the current resident judgment through the authenticated Ui status
/// read. Return None when there is no current assessment to report.
pub trait SituationProvider: Send + Sync {
    fn situation(&self) -> Option<SituationStatus>;
}

/// Supplies the resident's current perception freshness bucket for the
/// authenticated Ui status read. Read a cached projection without blocking,
/// and return None if the projection is unavailable.
pub trait PerceptionHeartbeatProvider: Send + Sync {
    fn perception_freshness(&self) -> Option<PerceptionFreshness>;
}

pub(super) fn read_perception_freshness(
    provider: &dyn PerceptionHeartbeatProvider,
    timeout: Duration,
    now: &impl Fn() -> Instant,
) -> PerceptionFreshness {
    let start = now();
    match catch_unwind(AssertUnwindSafe(|| provider.perception_freshness())) {
        Ok(freshness) if now().saturating_duration_since(start) < timeout => {
            freshness.unwrap_or_default()
        }
        Ok(_) => PerceptionFreshness::Unknown,
        Err(payload) => {
            // A custom panic payload may itself panic when dropped.
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(payload);
            }
            PerceptionFreshness::Unknown
        }
    }
}

/// Supplies the resident's current draft absence reason for the authenticated
/// Ui status read. Read a cached projection without blocking, and return None
/// if the projection is unavailable.
pub trait DraftAbsenceReasonProvider: Send + Sync {
    fn draft_absence_reason(&self) -> Option<DraftAbsenceReason>;
}

pub(super) fn read_draft_absence_reason(
    provider: &dyn DraftAbsenceReasonProvider,
    timeout: Duration,
    now: &impl Fn() -> Instant,
) -> DraftAbsenceReason {
    let start = now();
    match catch_unwind(AssertUnwindSafe(|| provider.draft_absence_reason())) {
        Ok(reason) if now().saturating_duration_since(start) < timeout => {
            reason.unwrap_or_default()
        }
        Ok(_) => DraftAbsenceReason::Unknown,
        Err(payload) => {
            // A custom panic payload may itself panic when dropped.
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(payload);
            }
            DraftAbsenceReason::Unknown
        }
    }
}

/// Ui-only extension of the existing coarse status projection.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiResidentStatus {
    #[serde(with = "State")]
    pub state: ResidentState,
    #[serde(with = "Bucket")]
    pub pending_proposal_count_bucket: PendingProposalCountBucket,
    #[serde(with = "activity")]
    pub last_episode_kind: Option<EpisodeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "situation")]
    pub situation: Option<SituationStatus>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "escalation_draft"
    )]
    pub escalation_draft: Option<EscalationDraftSummary>,
    /// Legacy responses omit this field and decode as unknown.
    #[serde(
        default,
        skip_serializing_if = "perception_is_unknown",
        with = "Freshness"
    )]
    pub perception_freshness: PerceptionFreshness,
    /// Legacy responses omit this field and decode as unknown.
    #[serde(
        default,
        skip_serializing_if = "draft_absence_is_unknown",
        with = "DraftAbsence"
    )]
    pub draft_absence_reason: DraftAbsenceReason,
}

fn perception_is_unknown(value: &PerceptionFreshness) -> bool {
    *value == PerceptionFreshness::Unknown
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PerceptionFreshness", rename_all = "snake_case")]
enum Freshness {
    Unknown,
    Recent,
    Stale,
}

fn draft_absence_is_unknown(value: &DraftAbsenceReason) -> bool {
    *value == DraftAbsenceReason::Unknown
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "DraftAbsenceReason", rename_all = "snake_case")]
enum DraftAbsence {
    Unknown,
    Present,
    NoDraft,
    Expired,
    Unreadable,
}

impl From<UiResidentStatus> for CoarseResidentStatus {
    fn from(status: UiResidentStatus) -> Self {
        Self {
            state: status.state,
            pending_proposal_count_bucket: status.pending_proposal_count_bucket,
            last_episode_kind: status.last_episode_kind,
        }
    }
}

mod situation {
    use super::SituationStatus;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "SituationStatus", rename_all = "snake_case")]
    enum Status {
        QuietContextClear,
        QuietLocked,
        QuietLongIdle,
        QuietClockNotAdvanced,
        WatchOfflineObserved,
        WatchDismissalCooldown,
        WatchAlreadyEscalated,
        WatchRecovering,
        EscalateOfflineSustained,
        UnjudgedUnknownContext,
        UnjudgedEmptyTelemetry,
        UnjudgedUnavailableTelemetry,
        UnjudgedStaleTelemetry,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Wire(#[serde(with = "Status")] SituationStatus);

    pub(super) fn serialize<S: Serializer>(
        value: &Option<SituationStatus>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(Wire).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<SituationStatus>, D::Error> {
        Ok(Option::<Wire>::deserialize(deserializer)?.map(|wire| wire.0))
    }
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

#[cfg(all(test, unix))]
mod tests;
