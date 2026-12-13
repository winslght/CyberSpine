//! A bounded, in-memory timeline of explicitly observed episode stages.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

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
}

/// Closed, payload-free outcomes for the limb stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimbOutcome {
    Completed,
    Failed,
    Unknown,
    NotRun,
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

    fn row_mut(&mut self, id: EpisodeId) -> Result<&mut EpisodeRow, WriteError> {
        self.episodes
            .iter_mut()
            .find(|(candidate, _)| *candidate == id)
            .map(|(_, row)| row)
            .ok_or(WriteError::UnknownEpisode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
