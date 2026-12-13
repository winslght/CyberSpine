//! Payload-free presentation of the latest closed-loop episode.

use cyberspine_journal::episode::{
    Code, Completeness, EpisodeRow, LimbOutcome, Stage, StageState as JournalStageState,
};

/// Render the selected journal row, or an empty state if the source has no row.
/// The only times displayed are the observation buckets supplied by the row.
pub fn journal_episode_lines(row: Option<&EpisodeRow>) -> Vec<String> {
    let Some(row) = row else {
        return vec!["Latest episode · No episode recorded".into()];
    };

    let mut lines = vec![completeness_line(row.completeness()).into()];
    lines.extend(Stage::ALL.into_iter().map(|stage| {
        let name = stage_name(stage);
        let (label, bucket) = match row.stage(stage) {
            JournalStageState::Unknown => return format!("{name} · Not recorded"),
            JournalStageState::Observed { code, bucket } => (observation_label(code), bucket),
            JournalStageState::LimbOutcome { outcome, bucket } => {
                let label = match outcome {
                    LimbOutcome::Completed => "Completed",
                    LimbOutcome::Failed => "Failed",
                    LimbOutcome::Unknown => "Unknown",
                    LimbOutcome::NotRun => "Not run",
                };
                (label, bucket)
            }
        };
        format!("{name} · {label} · Unix minute {}", bucket.unix_minute())
    }));
    lines
}

fn observation_label(code: Code) -> &'static str {
    match code {
        Code::Sensed | Code::BriefSent | Code::PlanReceived | Code::ActionProposed => "Done",
        Code::WakeEscalate => "Escalated",
        Code::WakeQuiet => "Quiet",
        Code::WakeDeferred => "Deferred",
        Code::Approved => "Approved",
        Code::Rejected => "Rejected",
        Code::ApprovalExpired => "Expired",
        Code::Executed => "Observed (limb receipt missing)",
        Code::Succeeded => "Succeeded",
        Code::Failed => "Failed",
        Code::Stopped => "Stopped",
        Code::Indeterminate => "Indeterminate",
    }
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Sensed => "Sensing",
        Stage::WakeDecision => "Wake decision",
        Stage::BriefSent => "Escalation brief",
        Stage::PlanReceived => "Plan received",
        Stage::ActionProposed => "Action proposed",
        Stage::Approval => "Approval",
        Stage::Executed => "Execution",
        Stage::Result => "Journal result",
    }
}

fn completeness_line(completeness: Completeness) -> &'static str {
    match completeness {
        Completeness::Incomplete => "Latest episode · Incomplete",
        Completeness::Complete => "Latest episode · Complete",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StageState {
    Done,
    Quiet,
    Escalated,
    Denied,
    #[default]
    Unknown,
    NotConnected,
    Incomplete,
    Deferred,
    Failed,
    Stopped,
}

impl StageState {
    fn label(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Quiet => "Quiet",
            Self::Escalated => "Escalated",
            Self::Denied => "Denied",
            Self::Unknown => "Unknown",
            Self::NotConnected => "Not connected",
            Self::Incomplete => "Incomplete",
            Self::Deferred => "Deferred",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }
}

/// Stage names mirror the journal projection. Unreported stages stay unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Episode {
    pub sensed: StageState,
    pub wake_decision: StageState,
    pub brief_sent: StageState,
    pub plan_received: StageState,
    pub action_proposed: StageState,
    pub approval: StageState,
    pub executed: StageState,
    pub result: StageState,
}

impl Episode {
    fn stages(self) -> [(Stage, StageState); 8] {
        [
            (Stage::Sensed, self.sensed),
            (Stage::WakeDecision, self.wake_decision),
            (Stage::BriefSent, self.brief_sent),
            (Stage::PlanReceived, self.plan_received),
            (Stage::ActionProposed, self.action_proposed),
            (Stage::Approval, self.approval),
            (Stage::Executed, self.executed),
            (Stage::Result, self.result),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LatestEpisode {
    #[default]
    NotConnected,
    NoData,
    /// The source explicitly reports that the loop has yet to run.
    NotRun,
    Recorded(Episode),
}

impl LatestEpisode {
    pub fn lines(self) -> Vec<String> {
        let episode = match self {
            Self::NotConnected => return vec!["Latest episode · No data (not connected)".into()],
            Self::NoData => return vec!["Latest episode · No data".into()],
            Self::NotRun => return vec!["Latest episode · Loop not run yet".into()],
            Self::Recorded(episode) => episode,
        };
        let stages = episode.stages();
        let incomplete = stages.iter().any(|(_, state)| {
            matches!(
                state,
                StageState::Unknown | StageState::NotConnected | StageState::Incomplete
            )
        });
        let completeness = if incomplete {
            Completeness::Incomplete
        } else {
            Completeness::Complete
        };
        let mut lines = vec![completeness_line(completeness).into()];
        lines.extend(
            stages
                .into_iter()
                .map(|(stage, state)| format!("{} · {}", stage_name(stage), state.label())),
        );
        lines
    }
}

#[cfg(test)]
mod tests;
