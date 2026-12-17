//! Authenticated desktop reads of locally recorded activity.

use crate::{Connector, ReadClient, Role, View, approval::JudgementSummary};
use serde::{Deserialize, Serialize};

pub mod history;
pub mod summary;

pub(super) const ACTIVITY_METHOD: &str = "today_activity";
pub(super) const OVERVIEW_METHOD: &str = "overview_activity";
pub(super) const LIVE_METHOD: &str = "overview_live";
pub(super) const MAX_LIVE_REPLY: usize = 4096;
pub(super) const MAX_OVERVIEW_REPLY: usize = 32 * 1024;
pub const MAX_OVERVIEW_CHANGES: usize = 12;
pub(super) const STATUS_METHOD: &str = "today_status";
pub(super) const MAX_ACTIVITY_REPLY: usize = 16 * 1024;
pub(super) const MAX_STATUS_REPLY: usize = 512;
pub const MAX_TODAY_APPS: usize = 64;
pub const MAX_RECENT_SEGMENTS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodayFocus {
    pub total_ms: u64,
    pub longest_ms: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppTotal {
    pub app: String,
    pub duration_ms: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivitySegment {
    /// A recorded lock span has no app.
    pub app: Option<String>,
    pub start_ms: i64,
    pub duration_ms: u64,
}

impl ActivitySegment {
    pub fn end_ms(&self) -> i64 {
        self.start_ms.saturating_add_unsigned(self.duration_ms)
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodayActivity {
    pub focus: Option<TodayFocus>,
    pub apps: Vec<AppTotal>,
    pub more_apps: bool,
    pub recent: Vec<ActivitySegment>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodayStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<TodayFocus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_judgement: Option<JudgementSummary>,
}

/// An authenticated projection of the resident's existing observations.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverviewActivity {
    pub recording: crate::ControlState,
    pub foreground_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<PerceptionPlugin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor_switches: Option<SensorSwitches>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_for_ms: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensors: Option<LiveSensors>,
    pub foreground: Option<ForegroundSpan>,
    pub distribution: Option<ActivityDistribution>,
    pub changes: Vec<ActivityChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    InstalledEnabled,
    InstalledDisabled,
    NotInstalled,
    UpgradeAvailable,
}

impl PluginState {
    pub fn enabled(state: Option<Self>) -> bool {
        state == Some(Self::InstalledEnabled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerceptionPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub version: String,
    pub category: String,
    pub state: PluginState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorSwitches {
    pub idle: Option<bool>,
    pub wifi: Option<bool>,
    pub power: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveSensors {
    pub idle_enabled: bool,
    pub wifi_enabled: bool,
    pub wifi_connected: Option<bool>,
    pub power_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_on_battery: Option<bool>,
    /// The Windows resident's screen-summary switch, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_enabled: Option<bool>,
    /// Wall time of the existing sensor tick so clients can also expire a delayed reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundSpan {
    pub app: String,
    pub started_ms: i64,
    pub observed_ms: i64,
    pub duration_ms: u64,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityDistribution {
    pub activity: TodayActivity,
    pub unassigned_ms: u64,
    pub recent_unassigned: Vec<ActivitySegment>,
    pub locked_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityChange {
    pub at_ms: i64,
    pub kind: ActivityChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActivityChangeKind {
    Foreground {
        from: String,
        to: String,
    },
    Paused,
    Resumed,
    RuleJudgement {
        #[serde(with = "crate::coarse_status::situation::Status")]
        status: crate::SituationStatus,
    },
}

impl OverviewActivity {
    pub(super) fn bounded(&self) -> bool {
        self.plugins
            .as_ref()
            .is_none_or(|plugins| plugins.len() <= 2)
            && self.fresh_for_ms.is_none_or(|ms| ms <= 5_000)
            && self.changes.len() <= MAX_OVERVIEW_CHANGES
            && self.distribution.as_ref().is_none_or(|data| {
                data.activity.bounded() && data.recent_unassigned.len() <= MAX_RECENT_SEGMENTS
            })
    }
}

/// Aggregate from the resident's recorded foreground spans. The retention
/// boundary is included so a clipped range cannot be presented as complete.
#[derive(Debug, PartialEq, Eq)]
pub struct RecordedAppUsage {
    pub retained_from_ms: i64,
    pub first_retained_span_ms: Option<i64>,
    /// First and last recorded boundaries inside the requested window.
    pub coverage_ms: Option<std::ops::Range<i64>>,
    /// Union of recorded foreground and lock spans inside the window.
    pub covered_ms: u64,
    pub duration_ms: u64,
    pub segments: usize,
}

pub trait TodayActivityProvider: Send + Sync {
    fn today_activity(&self) -> Option<TodayActivity>;

    /// Resident-only read. Bounds are UTC Unix milliseconds, start inclusive
    /// and end exclusive, resolved from Beijing time by the caller.
    fn recorded_app_usage(
        &self,
        _app: &str,
        _range: std::ops::Range<i64>,
    ) -> Option<RecordedAppUsage> {
        None
    }

    fn daily_activity_summary(&self) -> Option<summary::DailySummary> {
        None
    }

    fn overview_activity(&self) -> Option<OverviewActivity> {
        None
    }

    fn overview_live(&self) -> Option<OverviewActivity> {
        None
    }

    fn activity_history(&self, _query: &history::HistoryQuery) -> Option<history::HistoryReply> {
        None
    }
}

impl<C: Connector> ReadClient<C> {
    pub fn today_activity(&self) -> Option<TodayActivity> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(ACTIVITY_METHOD, MAX_ACTIVITY_REPLY)? {
            View::TodayActivity(activity) if activity.bounded() => Some(activity),
            _ => None,
        }
    }

    pub fn overview_live(&self) -> Option<OverviewActivity> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(LIVE_METHOD, MAX_LIVE_REPLY)? {
            View::OverviewActivity(activity) if activity.bounded() => Some(activity),
            _ => None,
        }
    }

    pub fn overview_activity(&self) -> Option<OverviewActivity> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(OVERVIEW_METHOD, MAX_OVERVIEW_REPLY)? {
            View::OverviewActivity(activity) if activity.bounded() => Some(activity),
            _ => None,
        }
    }

    pub fn today_status(&self) -> Option<TodayStatus> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(STATUS_METHOD, MAX_STATUS_REPLY)? {
            View::TodayStatus(status) => Some(status),
            _ => None,
        }
    }
}

impl TodayActivity {
    pub(super) fn bounded(&self) -> bool {
        self.apps.len() <= MAX_TODAY_APPS && self.recent.len() <= MAX_RECENT_SEGMENTS
    }
}

const BEIJING_OFFSET_MS: i64 = 8 * 60 * 60 * 1000;
const DAY_MS: i64 = 86_400_000;

fn beijing_seconds(unix_ms: i64) -> i64 {
    (unix_ms.rem_euclid(DAY_MS) + BEIJING_OFFSET_MS).rem_euclid(DAY_MS) / 1_000
}

fn minute_of_day(unix_ms: i64) -> String {
    let seconds = beijing_seconds(unix_ms);
    format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60)
}

pub fn time_of_day(unix_ms: i64) -> String {
    let seconds = beijing_seconds(unix_ms);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

pub fn duration_text(ms: u64) -> String {
    let seconds = ms / 1_000;
    let minutes = seconds / 60;
    match minutes {
        0 => format!("{seconds}秒"),
        1..60 => format!("{minutes}分"),
        _ => format!("{}小时{}分", minutes / 60, minutes % 60),
    }
}

pub fn summary_duration(ms: u64) -> String {
    let seconds = ms / 1_000;
    if seconds < 60 {
        return duration_text(ms);
    }
    let minutes = seconds / 60;
    let remainder = seconds % 60;
    if remainder == 0 {
        duration_text(ms)
    } else {
        format!("{}{remainder}秒", duration_text(minutes * 60_000))
    }
}

pub fn segment_line(segment: &ActivitySegment, show_end: bool) -> String {
    let mut time = time_of_day(segment.start_ms);
    if show_end {
        time.push('–');
        time.push_str(&time_of_day(segment.end_ms()));
    }
    format!(
        "{time} · {} · {}",
        segment.app.as_deref().unwrap_or("离开/锁屏"),
        if show_end {
            summary_duration(segment.duration_ms)
        } else {
            duration_text(segment.duration_ms)
        },
    )
}

pub fn activity_lines(activity: TodayActivity) -> Vec<String> {
    if activity.recent.is_empty() {
        return vec!["暂时没有今天的时段记录。".into()];
    }
    let mut lines = vec!["最近记录的时段（北京时间）".into()];
    lines.extend(
        activity
            .recent
            .iter()
            .map(|segment| segment_line(segment, false)),
    );
    lines
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::unix::test_support::pair;
    use cyberspine_agent::Agent;
    use cyberspine_store::Store;
    use std::{sync::Arc, time::Duration};

    struct Activity;

    impl TodayActivityProvider for Activity {
        fn overview_activity(&self) -> Option<OverviewActivity> {
            Some(OverviewActivity {
                recording: crate::ControlState::Running,
                foreground_enabled: false,
                plugins: None,
                sensor_switches: None,
                fresh_for_ms: None,
                sensors: None,
                foreground: None,
                distribution: None,
                changes: vec![
                    ActivityChange {
                        at_ms: 1,
                        kind: ActivityChangeKind::Resumed,
                    },
                    ActivityChange {
                        at_ms: 2,
                        kind: ActivityChangeKind::RuleJudgement {
                            status: crate::SituationStatus::QuietContextClear,
                        },
                    },
                ],
            })
        }

        fn today_activity(&self) -> Option<TodayActivity> {
            Some(TodayActivity {
                focus: Some(TodayFocus {
                    total_ms: 6000,
                    longest_ms: 6000,
                }),
                recent: vec![ActivitySegment {
                    app: Some("Editor.exe".into()),
                    start_ms: 57_600_000,
                    duration_ms: 6000,
                }],
                ..Default::default()
            })
        }

        fn daily_activity_summary(&self) -> Option<summary::DailySummary> {
            Some(summary::DailySummary::from_segments(
                57_610_000,
                self.today_activity()?.recent,
            ))
        }
    }

    #[test]
    fn summary_is_available_only_through_the_authenticated_ui() {
        let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let reads = agent.provider();
        for role in [Role::Ui, Role::Mcp] {
            let (server, client) = pair(role).unwrap();
            let server = server.with_today_activity_provider(Arc::new(Activity));
            std::thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&reads).unwrap());
                match role {
                    Role::Ui => {
                        assert_eq!(client.daily_activity_summary().unwrap().active_ms(), 6000)
                    }
                    Role::Mcp => assert!(client.request(summary::METHOD).is_none()),
                }
            });
        }
    }

    #[test]
    fn missing_desktop_extensions_do_not_invent_a_timeline_or_control_state() {
        let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let reads = agent.provider();
        let (server, client) = pair(Role::Ui).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            assert!(client.today_activity().is_none());
        });
        let (server, client) = pair(Role::Ui).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            assert!(client.control_status().is_none());
        });
    }

    #[test]
    fn authenticated_status_and_timeline_share_evidence_and_keep_gaps() {
        let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let reads = agent.provider();
        let (server, client) = pair(Role::Ui).unwrap();
        let server = server.with_today_activity_provider(Arc::new(Activity));
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            assert_eq!(
                client.today_status().unwrap(),
                TodayStatus {
                    focus: Activity.today_activity().unwrap().focus,
                    latest_judgement: None
                }
            );
        });
        let (server, client) = pair(Role::Ui).unwrap();
        let server = server.with_today_activity_provider(Arc::new(Activity));
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            let lines = activity_lines(client.today_activity().unwrap());
            assert_eq!(lines.last().unwrap(), "00:00:00 · Editor.exe · 6秒");
        });
        for role in [Role::Ui, Role::Mcp] {
            let (server, client) = pair(role).unwrap();
            let server = server.with_today_activity_provider(Arc::new(Activity));
            std::thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&reads).unwrap());
                let reply = client.request(OVERVIEW_METHOD);
                if role == Role::Ui {
                    assert!(matches!(reply, Some(View::OverviewActivity(data))
                        if data.changes == Activity.overview_activity().unwrap().changes
                            && data.distribution.is_none()));
                } else {
                    assert!(reply.is_none());
                }
            });
        }
        let (server, client) = pair(Role::Mcp).unwrap();
        let server = server.with_today_activity_provider(Arc::new(Activity));
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            assert!(client.request(ACTIVITY_METHOD).is_none());
        });
        assert_eq!(
            serde_json::from_str::<TodayStatus>("{}").unwrap(),
            TodayStatus::default()
        );
        assert_eq!(
            activity_lines(TodayActivity::default()),
            ["暂时没有今天的时段记录。"]
        );
    }
}
