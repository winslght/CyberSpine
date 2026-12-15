//! Payload-free presentation of the latest closed-loop episode.

use cyberspine_journal::episode::{Completeness, Stage};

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
