//! Payload-free presentation of the latest closed-loop episode.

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
    fn stages(self) -> [(&'static str, StageState); 8] {
        [
            ("Sensing", self.sensed),
            ("Wake decision", self.wake_decision),
            ("Escalation brief", self.brief_sent),
            ("Plan received", self.plan_received),
            ("Action proposed", self.action_proposed),
            ("Approval", self.approval),
            ("Execution", self.executed),
            ("Journal result", self.result),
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
        let mut lines = vec![if incomplete {
            "Latest episode · Incomplete".into()
        } else {
            "Latest episode · Complete".into()
        }];
        lines.extend(
            stages
                .into_iter()
                .map(|(stage, state)| format!("{stage} · {}", state.label())),
        );
        lines
    }
}
