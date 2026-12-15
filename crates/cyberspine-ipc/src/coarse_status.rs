pub use cyberspine_mcp::{
    CoarseResidentStatus, EpisodeKind, PendingProposalCountBucket, ResidentState,
};
pub use cyberspine_ui::resident_status::{DraftAbsenceReason, PerceptionFreshness};
pub use cyberspine_ui::situation::{SituationStatus, SituationView};
use serde::{Deserialize, Serialize};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

use crate::escalation_draft::{self, EscalationDraftSummary};

pub(super) const METHOD: &str = "coarse_resident_status";
// Preserve the existing budget and reserve space for the weekly field with
// seven count-bearing days and the weekly totals.
pub(super) const MAX_RESPONSE: usize = 512 + 160 + 1107;

mod weekly_counts;
pub(super) use weekly_counts::read_weekly_counts;
pub use weekly_counts::{RecordedWeek, WeeklyCountsBucket, WeeklyCountsProvider, WeeklyDayCounts};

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
    read_cached_projection(|| provider.perception_freshness(), timeout, now)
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
    read_cached_projection(|| provider.draft_absence_reason(), timeout, now)
}

/// Supplies today's coarse counts for the authenticated Ui status read.
/// Read a cached projection without blocking. Return NoData only when
/// today's records were checked and there were none. Return None if unreadable.
pub trait DailyCountsProvider: Send + Sync {
    fn daily_counts(&self) -> Option<DailyCountsBucket>;
}

pub(super) fn read_daily_counts(
    provider: &dyn DailyCountsProvider,
    timeout: Duration,
    now: &impl Fn() -> Instant,
) -> DailyCountsBucket {
    read_cached_projection(|| provider.daily_counts(), timeout, now)
}

fn read_cached_projection<T: Default>(
    read: impl FnOnce() -> Option<T>,
    timeout: Duration,
    now: &impl Fn() -> Instant,
) -> T {
    let start = now();
    match catch_unwind(AssertUnwindSafe(read)) {
        Ok(value) if now().saturating_duration_since(start) < timeout => value.unwrap_or_default(),
        Ok(_) => T::default(),
        Err(payload) => {
            // A custom panic payload may itself panic when dropped.
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(payload);
            }
            T::default()
        }
    }
}

/// Evidence available for today's activity counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum DailyCountsBucket {
    Unknown {},
    NoData {},
    Counts {
        rounds: DailyCount,
        quiet: DailyCount,
        escalated: DailyCount,
    },
}

impl Default for DailyCountsBucket {
    fn default() -> Self {
        Self::Unknown {}
    }
}

impl DailyCountsBucket {
    fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown {})
    }
}

/// An exact count below 99, or a capped count representing 99 or more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DailyCountWire")]
pub struct DailyCount {
    count: u8,
    capped: bool,
}

impl DailyCount {
    const CAP: u8 = 99;

    /// Accept a source count already capped at 99, where 99 means 99 or more.
    pub fn from_capped_count(count: u8) -> Option<Self> {
        (count <= Self::CAP).then_some(Self {
            count,
            capped: count == Self::CAP,
        })
    }

    pub fn count(self) -> u8 {
        self.count
    }

    pub fn is_capped(self) -> bool {
        self.capped
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DailyCountWire {
    count: u8,
    capped: bool,
}

impl TryFrom<DailyCountWire> for DailyCount {
    type Error = &'static str;

    fn try_from(wire: DailyCountWire) -> Result<Self, Self::Error> {
        Self::from_capped_count(wire.count)
            .filter(|count| count.is_capped() == wire.capped)
            .ok_or("invalid daily count or cap flag")
    }
}

/// Ui-only extension of the existing coarse status projection.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiResidentStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<super::ControlStatus>,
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
    /// Responses without a daily counts projection decode as unknown.
    #[serde(default, skip_serializing_if = "DailyCountsBucket::is_unknown")]
    pub daily_counts: DailyCountsBucket,
    /// Responses without a weekly counts projection decode as unknown.
    #[serde(default, skip_serializing_if = "WeeklyCountsBucket::is_unknown")]
    pub weekly_counts: WeeklyCountsBucket,
}

fn perception_is_unknown(value: &PerceptionFreshness) -> bool {
    *value == PerceptionFreshness::Unknown
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PerceptionFreshness", rename_all = "snake_case")]
pub(super) enum Freshness {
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

pub(super) mod situation {
    use super::SituationStatus;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "SituationStatus", rename_all = "snake_case")]
    pub(crate) enum Status {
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
