//! A bounded, in-memory timeline of explicitly observed episode stages.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

mod daily_counts;
pub use daily_counts::{DailyCountError, DailyCountStore, resident_daily_count_sink};

pub const MAX_EPISODES: usize = 128;
const MILLIS_PER_MINUTE: u64 = 60_000;
static NEXT_EPISODE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EpisodeId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinuteBucket(u64);

impl MinuteBucket {
    pub fn from_unix_ms(unix_ms: u64) -> Self {
        Self(unix_ms / MILLIS_PER_MINUTE)
    }

    pub fn unix_minute(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Sensed,
    WakeDecision,
    BriefSent,
    PlanReceived,
    ActionProposed,
    Approval,
    Executed,
    Result,
}

impl Stage {
    pub const ALL: [Self; 8] = [
        Self::Sensed,
        Self::WakeDecision,
        Self::BriefSent,
        Self::PlanReceived,
        Self::ActionProposed,
        Self::Approval,
        Self::Executed,
        Self::Result,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sensed => "sensed",
            Self::WakeDecision => "wake_decision",
            Self::BriefSent => "brief_sent",
            Self::PlanReceived => "plan_received",
            Self::ActionProposed => "action_proposed",
            Self::Approval => "approval",
            Self::Executed => "executed",
            Self::Result => "result",
        }
    }
}

/// Each code belongs to exactly one stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Sensed,
    WakeEscalate,
    WakeQuiet,
    WakeDeferred,
    BriefSent,
    PlanReceived,
    ActionProposed,
    Approved,
    Rejected,
    ApprovalExpired,
    Executed,
    Succeeded,
    Failed,
    Stopped,
    Indeterminate,
}

impl Code {
    pub fn stage(self) -> Stage {
        match self {
            Self::Sensed => Stage::Sensed,
            Self::WakeEscalate | Self::WakeQuiet | Self::WakeDeferred => Stage::WakeDecision,
            Self::BriefSent => Stage::BriefSent,
            Self::PlanReceived => Stage::PlanReceived,
            Self::ActionProposed => Stage::ActionProposed,
            Self::Approved | Self::Rejected | Self::ApprovalExpired => Stage::Approval,
            Self::Executed => Stage::Executed,
            Self::Succeeded | Self::Failed | Self::Stopped | Self::Indeterminate => Stage::Result,
        }
    }

    fn summary_label(self) -> &'static str {
        match self {
            Self::Sensed => "sensed",
            Self::WakeEscalate => "wake escalated",
            Self::WakeQuiet => "wake quiet",
            Self::WakeDeferred => "wake deferred",
            Self::BriefSent => "brief sent",
            Self::PlanReceived => "plan received",
            Self::ActionProposed => "action proposed",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::ApprovalExpired => "approval expired",
            Self::Executed => "execution recorded",
            Self::Succeeded => "result succeeded",
            Self::Failed => "result failed",
            Self::Stopped => "result stopped",
            Self::Indeterminate => "result indeterminate",
        }
    }
}

/// Closed, payload-free outcomes for the limb stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimbOutcome {
    Completed,
    Failed,
    Unknown,
    NotRun,
}

impl LimbOutcome {
    fn summary_label(self) -> &'static str {
        match self {
            Self::Completed => "limb completed",
            Self::Failed => "limb failed",
            Self::Unknown => "limb outcome unknown",
            Self::NotRun => "limb not run",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageState {
    Unknown,
    Observed {
        bucket: MinuteBucket,
        code: Code,
    },
    LimbOutcome {
        bucket: MinuteBucket,
        outcome: LimbOutcome,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completeness {
    Incomplete,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpisodeRow {
    stages: [StageState; Stage::ALL.len()],
    limb_outcome: Option<(MinuteBucket, LimbOutcome)>,
}

impl EpisodeRow {
    pub fn stage(&self, stage: Stage) -> StageState {
        if stage == Stage::Executed
            && let Some((bucket, outcome)) = self.limb_outcome
        {
            return StageState::LimbOutcome { bucket, outcome };
        }
        self.stages[stage as usize]
    }

    /// Complete means every stage has evidence, including a known limb outcome.
    pub fn completeness(&self) -> Completeness {
        if matches!(self.limb_outcome, None | Some((_, LimbOutcome::Unknown)))
            || Stage::ALL
                .into_iter()
                .any(|stage| self.stage(stage) == StageState::Unknown)
        {
            Completeness::Incomplete
        } else {
            Completeness::Complete
        }
    }

    fn summary_line(&self, now: MinuteBucket) -> String {
        let furthest_stage = self.stages[..Stage::Result as usize]
            .iter()
            .rev()
            .find_map(|state| match *state {
                StageState::Observed { code, .. } => Some(code),
                _ => None,
            });
        let kind = match (furthest_stage.map(Code::stage), self.limb_outcome) {
            (_, Some(_)) | (Some(Stage::ActionProposed | Stage::Approval | Stage::Executed), _) => {
                "Action"
            }
            (Some(_), None) => "Activity",
            (None, None) => "Episode",
        };
        let receipt = self
            .limb_outcome
            .map(|(_, outcome)| outcome.summary_label());
        let age = self.summary_age(now);
        match (self.stage(Stage::Result), receipt) {
            (StageState::Observed { code, .. }, Some(receipt)) => {
                format!("{kind} | {}, {receipt} | {age}", code.summary_label())
            }
            (StageState::Observed { code, .. }, None) => {
                format!("{kind} | {} | {age}", code.summary_label())
            }
            (_, Some(receipt)) => format!("{kind} | {receipt} | {age}"),
            _ => {
                let stage = furthest_stage.map_or("stage unknown", Code::summary_label);
                format!("{kind} | {stage} | {age}")
            }
        }
    }

    fn summary_age(&self, now: MinuteBucket) -> &'static str {
        let latest_minute = self
            .stages
            .iter()
            .filter_map(|state| match *state {
                StageState::Observed { bucket, .. } => Some(bucket.unix_minute()),
                _ => None,
            })
            .chain(self.limb_outcome.map(|(bucket, _)| bucket.unix_minute()))
            .max();
        match latest_minute.and_then(|minute| now.unix_minute().checked_sub(minute)) {
            Some(0..=4) => "under 5 min ago",
            Some(5..=59) => "5–59 min ago",
            Some(60..=1439) => "1–23 hr ago",
            Some(_) => "1+ days ago",
            None => "age unknown",
        }
    }
}

impl fmt::Display for EpisodeRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.completeness())?;
        for stage in Stage::ALL {
            write!(f, " | {}=", stage.label())?;
            match self.stage(stage) {
                StageState::Unknown => f.write_str("Unknown")?,
                StageState::Observed { bucket, code } => {
                    write!(f, "{code:?}@{}m", bucket.unix_minute())?;
                }
                StageState::LimbOutcome { bucket, outcome } => {
                    write!(f, "{outcome:?}@{}m", bucket.unix_minute())?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    IdExhausted,
    UnknownEpisode,
    ConflictingObservation,
}

/// Display-ready episode lines, or an explicit empty state for the caller to render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EpisodeSummaries {
    Empty,
    Lines(Vec<String>),
}

/// Upper bound for each daily or weekly counter. This value means "99 or more".
pub const DAILY_EPISODE_COUNT_CAP: u8 = 99;

/// Counts of explicitly recorded stages in the retained journal.
/// The episode codes carry no evidence of draft creation or dismissal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DailyEpisodeCounts {
    pub sensed: u8,
    pub quiet: u8,
    /// Escalation decisions recorded at the wake stage.
    pub escalated: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyEpisodeSummary {
    /// No retained evidence falls within the supplied day.
    NoData,
    /// The day has evidence, which may all belong to stages outside the counters.
    Observed(DailyEpisodeCounts),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeeklyEpisodeSummary {
    /// No day in the window has retained evidence.
    NoData,
    Observed {
        /// Sum of the observed days, with each counter capped at 99 or more.
        totals: DailyEpisodeCounts,
        /// Days with retained evidence, including days with all-zero counters.
        days_with_data: u8,
    },
}

/// Aggregates up to seven daily summaries in oldest-to-newest order.
/// If more are supplied, only the last seven are used. Represent days with no
/// retained evidence as `DailyEpisodeSummary::NoData` to preserve calendar gaps.
pub fn weekly_summary(days: &[DailyEpisodeSummary]) -> WeeklyEpisodeSummary {
    let mut totals = DailyEpisodeCounts::default();
    let mut days_with_data = 0;
    for day in &days[days.len().saturating_sub(7)..] {
        let DailyEpisodeSummary::Observed(counts) = day else {
            continue;
        };

        days_with_data += 1;
        totals.sensed = totals
            .sensed
            .saturating_add(counts.sensed)
            .min(DAILY_EPISODE_COUNT_CAP);
        totals.quiet = totals
            .quiet
            .saturating_add(counts.quiet)
            .min(DAILY_EPISODE_COUNT_CAP);
        totals.escalated = totals
            .escalated
            .saturating_add(counts.escalated)
            .min(DAILY_EPISODE_COUNT_CAP);
    }
    if days_with_data == 0 {
        WeeklyEpisodeSummary::NoData
    } else {
        WeeklyEpisodeSummary::Observed {
            totals,
            days_with_data,
        }
    }
}

#[derive(Default)]
pub struct EpisodeJournal {
    episodes: VecDeque<(EpisodeId, EpisodeRow)>,
}

impl EpisodeJournal {
    /// Starts a row with unknown stages and evicts the oldest row at capacity.
    pub fn start(&mut self) -> Result<EpisodeId, WriteError> {
        let id = NEXT_EPISODE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| WriteError::IdExhausted)?;
        let id = EpisodeId(id);
        if self.episodes.len() == MAX_EPISODES {
            self.episodes.pop_front();
        }
        self.episodes.push_back((
            id,
            EpisodeRow {
                stages: [StageState::Unknown; Stage::ALL.len()],
                limb_outcome: None,
            },
        ));
        Ok(id)
    }

    /// Records only the named stage. Late observations may fill earlier gaps.
    /// Repeating an identical bucket and code is idempotent.
    pub fn record(
        &mut self,
        id: EpisodeId,
        bucket: MinuteBucket,
        code: Code,
    ) -> Result<(), WriteError> {
        let row = self.row_mut(id)?;
        if code == Code::Executed && matches!(row.limb_outcome, Some((_, LimbOutcome::NotRun))) {
            return Err(WriteError::ConflictingObservation);
        }
        let slot = &mut row.stages[code.stage() as usize];
        let observed = StageState::Observed { bucket, code };
        if *slot != StageState::Unknown && *slot != observed {
            return Err(WriteError::ConflictingObservation);
        }
        *slot = observed;
        Ok(())
    }

    /// Records the closed outcome from a validated limb receipt or an explicit
    /// caller decision that the limb was skipped. The caller binds the evidence
    /// to this episode and supplies its observation minute.
    /// Repeating an identical bucket and outcome is idempotent.
    pub fn record_limb_receipt(
        &mut self,
        id: EpisodeId,
        bucket: MinuteBucket,
        outcome: LimbOutcome,
    ) -> Result<(), WriteError> {
        let row = self.row_mut(id)?;
        let receipt = (bucket, outcome);
        if row.limb_outcome.is_some_and(|existing| existing != receipt)
            || (outcome == LimbOutcome::NotRun
                && row.stages[Stage::Executed as usize] != StageState::Unknown)
        {
            return Err(WriteError::ConflictingObservation);
        }
        row.limb_outcome = Some(receipt);
        Ok(())
    }

    /// Returns one row per retained episode in episode creation order.
    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &EpisodeRow> + ExactSizeIterator {
        self.episodes.iter().map(|(_, row)| row)
    }

    /// Returns one line per retained episode (at most [`MAX_EPISODES`]), newest
    /// by creation order first. Proposal, approval, execution, or limb receipt
    /// evidence yields `Action`. Earlier stages yield `Activity`, with `Episode`
    /// as the fallback. A line shows the furthest recorded stage or outcome,
    /// with the limb receipt visible alongside any recorded result. Age uses the
    /// latest recorded evidence minute and is unknown if evidence is absent or
    /// from the future relative to `now`.
    pub fn summaries(&self, now: MinuteBucket) -> EpisodeSummaries {
        if self.episodes.is_empty() {
            EpisodeSummaries::Empty
        } else {
            EpisodeSummaries::Lines(self.rows().rev().map(|row| row.summary_line(now)).collect())
        }
    }

    /// Summarizes evidence from up to [`MAX_EPISODES`] retained episodes in
    /// `[day_start, next_day_start)`. The caller supplies both boundaries as Unix minute
    /// buckets. Each observation belongs to its own day, including across an
    /// episode that spans the boundary. Equal or reversed bounds give `NoData`.
    /// Deferred wake decisions do not increment either wake counter.
    pub fn daily_summary(
        &self,
        day_start: MinuteBucket,
        next_day_start: MinuteBucket,
    ) -> DailyEpisodeSummary {
        let day = day_start.unix_minute()..next_day_start.unix_minute();
        let mut counts: Option<DailyEpisodeCounts> = None;
        for row in self.rows() {
            if row
                .limb_outcome
                .is_some_and(|(bucket, _)| day.contains(&bucket.unix_minute()))
            {
                counts.get_or_insert_default();
            }

            // The execution observation can predate the receipt shown by `stage()`.
            for &state in &row.stages {
                let StageState::Observed { bucket, code } = state else {
                    continue;
                };
                if !day.contains(&bucket.unix_minute()) {
                    continue;
                }

                let counts = counts.get_or_insert_default();
                let counter = match code {
                    Code::Sensed => &mut counts.sensed,
                    Code::WakeQuiet => &mut counts.quiet,
                    Code::WakeEscalate => &mut counts.escalated,
                    _ => continue,
                };
                *counter = counter.saturating_add(1).min(DAILY_EPISODE_COUNT_CAP);
            }
        }
        counts.map_or(DailyEpisodeSummary::NoData, DailyEpisodeSummary::Observed)
    }

    fn row_mut(&mut self, id: EpisodeId) -> Result<&mut EpisodeRow, WriteError> {
        self.episodes
            .iter_mut()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, row)| row)
            .ok_or(WriteError::UnknownEpisode)
    }
}

#[cfg(test)]
mod daily_tests;

#[cfg(test)]
mod weekly_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_distinguish_an_empty_journal_from_a_started_episode() {
        let mut journal = EpisodeJournal::default();
        let now = MinuteBucket::from_unix_ms(0);
        assert_eq!(journal.summaries(now), EpisodeSummaries::Empty);

        journal.start().unwrap();
        assert_eq!(
            journal.summaries(now),
            EpisodeSummaries::Lines(vec!["Episode | stage unknown | age unknown".into()])
        );
    }

    #[test]
    fn summaries_keep_the_receipt_visible_alongside_the_result() {
        for (outcome, label) in [
            (LimbOutcome::Completed, "limb completed"),
            (LimbOutcome::Failed, "limb failed"),
            (LimbOutcome::Unknown, "limb outcome unknown"),
            (LimbOutcome::NotRun, "limb not run"),
        ] {
            let mut journal = EpisodeJournal::default();
            let id = journal.start().unwrap();
            let result_time = MinuteBucket::from_unix_ms(120_000_000);
            let receipt_time = MinuteBucket::from_unix_ms(123_600_000);
            journal.record(id, result_time, Code::Stopped).unwrap();
            assert_eq!(
                journal.summaries(receipt_time),
                EpisodeSummaries::Lines(vec!["Episode | result stopped | 1–23 hr ago".into()])
            );

            journal
                .record_limb_receipt(id, receipt_time, outcome)
                .unwrap();
            assert_eq!(
                journal.summaries(receipt_time),
                EpisodeSummaries::Lines(vec![format!(
                    "Action | result stopped, {label} | under 5 min ago"
                )])
            );
        }
    }

    #[test]
    fn summary_age_has_fixed_buckets_and_does_not_treat_future_evidence_as_recent() {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        journal
            .record(id, MinuteBucket(10_000), Code::Rejected)
            .unwrap();
        for (now, label) in [
            (9_999, "age unknown"),
            (10_000, "under 5 min ago"),
            (10_004, "under 5 min ago"),
            (10_005, "5–59 min ago"),
            (10_059, "5–59 min ago"),
            (10_060, "1–23 hr ago"),
            (11_439, "1–23 hr ago"),
            (11_440, "1+ days ago"),
            (u64::MAX, "1+ days ago"),
        ] {
            assert_eq!(
                journal.summaries(MinuteBucket(now)),
                EpisodeSummaries::Lines(vec![format!("Action | rejected | {label}")])
            );
        }
    }

    #[test]
    fn summaries_are_bounded_and_ordered_by_creation_even_with_late_evidence() {
        let mut journal = EpisodeJournal::default();
        let evicted = journal.start().unwrap();
        let oldest_retained = journal.start().unwrap();
        for _ in 2..MAX_EPISODES {
            journal.start().unwrap();
        }
        journal
            .record(evicted, MinuteBucket(200), Code::Sensed)
            .unwrap();
        let newest = journal.start().unwrap();
        journal
            .record_limb_receipt(newest, MinuteBucket(100), LimbOutcome::Failed)
            .unwrap();
        journal
            .record(oldest_retained, MinuteBucket(200), Code::WakeQuiet)
            .unwrap();

        let EpisodeSummaries::Lines(lines) = journal.summaries(MinuteBucket(200)) else {
            panic!("retained episodes must have summary lines");
        };
        assert_eq!(lines.len(), MAX_EPISODES);
        assert_eq!(lines[0], "Action | limb failed | 1–23 hr ago");
        assert_eq!(
            lines[MAX_EPISODES - 1],
            "Activity | wake quiet | under 5 min ago"
        );
        assert!(
            lines[1..MAX_EPISODES - 1]
                .iter()
                .all(|line| line == "Episode | stage unknown | age unknown")
        );
    }

    #[test]
    fn a_result_leaves_every_unobserved_stage_unknown() {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(59_999);
        journal.record(id, bucket, Code::Stopped).unwrap();

        let row = journal.rows().next().unwrap();
        assert_eq!(row.completeness(), Completeness::Incomplete);
        assert_eq!(
            row.to_string(),
            "Incomplete | sensed=Unknown | wake_decision=Unknown | brief_sent=Unknown | \
             plan_received=Unknown | action_proposed=Unknown | approval=Unknown | \
             executed=Unknown | result=Stopped@0m"
        );
    }

    #[test]
    fn every_explicit_stage_is_required_for_a_complete_row() {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(60_000);
        let codes = [
            Code::Sensed,
            Code::WakeEscalate,
            Code::BriefSent,
            Code::PlanReceived,
            Code::ActionProposed,
            Code::Approved,
            Code::Executed,
            Code::Succeeded,
        ];
        for code in codes.into_iter().skip(1).rev() {
            journal.record(id, bucket, code).unwrap();
        }
        let row = journal.rows().next().unwrap();
        assert_eq!(row.completeness(), Completeness::Incomplete);
        assert_eq!(row.stage(Stage::Sensed), StageState::Unknown);

        journal.record(id, bucket, Code::Sensed).unwrap();
        let row = journal.rows().next().unwrap();
        assert_eq!(row.completeness(), Completeness::Incomplete);
        for (stage, code) in Stage::ALL.into_iter().zip(codes) {
            assert_eq!(row.stage(stage), StageState::Observed { bucket, code });
        }

        journal
            .record_limb_receipt(id, bucket, LimbOutcome::Completed)
            .unwrap();
        let row = journal.rows().next().unwrap();
        assert_eq!(row.completeness(), Completeness::Complete);
        assert!(
            row.to_string()
                .ends_with(" | executed=Completed@1m | result=Succeeded@1m")
        );
        assert_eq!(bucket.unix_minute(), 1);
    }

    #[test]
    fn a_receipt_projects_only_its_outcome_and_leaves_other_stages_unknown() {
        for (outcome, label) in [
            (LimbOutcome::Completed, "Completed"),
            (LimbOutcome::Failed, "Failed"),
            (LimbOutcome::Unknown, "Unknown"),
            (LimbOutcome::NotRun, "NotRun"),
        ] {
            let mut journal = EpisodeJournal::default();
            let id = journal.start().unwrap();
            let bucket = MinuteBucket::from_unix_ms(119_999);
            journal.record_limb_receipt(id, bucket, outcome).unwrap();
            let row = journal.rows().next().unwrap();
            assert_eq!(row.completeness(), Completeness::Incomplete);
            assert_eq!(
                row.stage(Stage::Executed),
                StageState::LimbOutcome { bucket, outcome }
            );
            assert!(
                row.to_string()
                    .ends_with(&format!(" | executed={label}@1m | result=Unknown"))
            );
            for stage in Stage::ALL
                .into_iter()
                .filter(|stage| *stage != Stage::Executed)
            {
                assert_eq!(row.stage(stage), StageState::Unknown);
            }
        }
    }

    #[test]
    fn completeness_distinguishes_known_dispositions_from_an_unknown_receipt() {
        for (outcome, completeness) in [
            (LimbOutcome::Failed, Completeness::Complete),
            (LimbOutcome::Unknown, Completeness::Incomplete),
            (LimbOutcome::NotRun, Completeness::Complete),
        ] {
            let mut journal = EpisodeJournal::default();
            let id = journal.start().unwrap();
            let bucket = MinuteBucket::from_unix_ms(0);
            for code in [
                Code::Sensed,
                Code::WakeEscalate,
                Code::BriefSent,
                Code::PlanReceived,
                Code::ActionProposed,
                Code::Rejected,
                Code::Stopped,
            ] {
                journal.record(id, bucket, code).unwrap();
            }
            journal.record_limb_receipt(id, bucket, outcome).unwrap();
            assert_eq!(journal.rows().next().unwrap().completeness(), completeness);
        }
    }

    #[test]
    fn receipts_reject_conflicts_and_foreign_handles() {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        let foreign_id = EpisodeJournal::default().start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(60_000);
        journal
            .record_limb_receipt(id, bucket, LimbOutcome::Failed)
            .unwrap();
        journal
            .record_limb_receipt(id, MinuteBucket::from_unix_ms(119_999), LimbOutcome::Failed)
            .unwrap();
        assert_eq!(
            journal.record_limb_receipt(id, bucket, LimbOutcome::Completed),
            Err(WriteError::ConflictingObservation)
        );
        assert_eq!(
            journal.record_limb_receipt(
                id,
                MinuteBucket::from_unix_ms(120_000),
                LimbOutcome::Failed
            ),
            Err(WriteError::ConflictingObservation)
        );
        assert_eq!(
            journal.record_limb_receipt(foreign_id, bucket, LimbOutcome::Completed),
            Err(WriteError::UnknownEpisode)
        );
        assert_eq!(
            journal.rows().next().unwrap().stage(Stage::Executed),
            StageState::LimbOutcome {
                bucket,
                outcome: LimbOutcome::Failed
            }
        );
    }

    #[test]
    fn execution_and_not_run_conflict_in_either_order() {
        let mut journal = EpisodeJournal::default();
        let executed = journal.start().unwrap();
        let skipped = journal.start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(0);
        journal.record(executed, bucket, Code::Executed).unwrap();
        journal
            .record_limb_receipt(skipped, bucket, LimbOutcome::NotRun)
            .unwrap();
        assert_eq!(
            journal.record_limb_receipt(executed, bucket, LimbOutcome::NotRun),
            Err(WriteError::ConflictingObservation)
        );
        assert_eq!(
            journal.record(skipped, bucket, Code::Executed),
            Err(WriteError::ConflictingObservation)
        );
    }

    #[test]
    fn conflicting_and_cross_journal_updates_preserve_the_row() {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        let foreign_id = EpisodeJournal::default().start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(60_001);
        journal.record(id, bucket, Code::Rejected).unwrap();
        journal
            .record(id, MinuteBucket::from_unix_ms(119_999), Code::Rejected)
            .unwrap();
        assert_eq!(
            journal.record(id, bucket, Code::Approved),
            Err(WriteError::ConflictingObservation)
        );
        assert_eq!(
            journal.record(foreign_id, bucket, Code::Executed),
            Err(WriteError::UnknownEpisode)
        );
        let row = journal.rows().next().unwrap();
        assert_eq!(
            row.stage(Stage::Approval),
            StageState::Observed {
                bucket,
                code: Code::Rejected
            }
        );
        assert_eq!(row.stage(Stage::Executed), StageState::Unknown);
    }

    #[test]
    fn retention_evicts_by_creation_order_and_refuses_evicted_ids() {
        let mut journal = EpisodeJournal::default();
        let oldest = journal.start().unwrap();
        let second = journal.start().unwrap();
        for _ in 2..MAX_EPISODES {
            journal.start().unwrap();
        }
        let bucket = MinuteBucket::from_unix_ms(0);
        journal.record(second, bucket, Code::Sensed).unwrap();
        journal.record(oldest, bucket, Code::WakeQuiet).unwrap();
        let newest = journal.start().unwrap();
        assert_eq!(
            journal.record(oldest, bucket, Code::Stopped),
            Err(WriteError::UnknownEpisode)
        );
        assert_eq!(
            journal.record_limb_receipt(oldest, bucket, LimbOutcome::Completed),
            Err(WriteError::UnknownEpisode)
        );
        journal.record(newest, bucket, Code::WakeQuiet).unwrap();
        let mut rows = journal.rows();
        assert_eq!(rows.len(), MAX_EPISODES);
        assert_eq!(
            rows.next().unwrap().stage(Stage::Sensed),
            StageState::Observed {
                bucket,
                code: Code::Sensed
            }
        );
        assert_eq!(
            rows.next_back().unwrap().stage(Stage::WakeDecision),
            StageState::Observed {
                bucket,
                code: Code::WakeQuiet
            }
        );
    }
}
