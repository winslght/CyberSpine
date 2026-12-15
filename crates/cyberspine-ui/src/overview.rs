//! Presentation inputs for the desktop overview.

use crate::confirmation::card::feed::ReviewItemId;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Overview {
    pub activity: Option<Activity>,
    pub judgements: Option<Vec<Change>>,
    pub review_target: Option<ReviewTarget>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReviewTarget {
    pub id: ReviewItemId,
    pub name: String,
    pub trial_deadline: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Activity {
    pub recording: Recording,
    pub foreground_enabled: bool,
    pub sensors: Option<Sensors>,
    pub foreground: Option<Foreground>,
    pub distribution: Option<Distribution>,
    pub changes: Vec<Change>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Sensors {
    pub idle_enabled: bool,
    pub wifi_enabled: bool,
    pub wifi_connected: Option<bool>,
    pub power_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recording {
    Running,
    Pausing,
    Paused,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Foreground {
    pub app: String,
    pub started_ms: i64,
    pub observed_ms: i64,
    pub duration_ms: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Distribution {
    pub rows: Vec<TimeRow>,
    pub recent: Vec<Period>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TimeRow {
    pub kind: TimeKind,
    pub duration_ms: u64,
    pub periods: Vec<Period>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TimeKind {
    App(String),
    OtherApps,
    Unassigned,
    Locked,
}

impl TimeKind {
    pub fn label(&self) -> &str {
        match self {
            Self::App(name) => name,
            Self::OtherApps => "其余已识别应用",
            Self::Unassigned => "未归属",
            Self::Locked => "锁屏",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub app: Option<String>,
    pub started_ms: i64,
    pub duration_ms: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    pub at_ms: i64,
    pub label: String,
    pub observed: Option<String>,
    pub assessment: Option<String>,
    pub suggestion: Option<&'static str>,
    pub tone: ChangeTone,
    pub inferred: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeTone {
    Fact,
    Normal,
    Inference,
    Failure,
}

impl Overview {
    pub fn recent_changes(&self) -> Vec<&Change> {
        let mut entries: Vec<_> = self
            .activity
            .iter()
            .flat_map(|activity| &activity.changes)
            .chain(self.judgements.iter().flatten())
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at_ms));
        entries
    }
}
