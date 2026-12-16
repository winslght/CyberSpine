use std::time::Instant;

use cyberspine_ipc::ControlState;
use cyberspine_ipc::today::{
    ForegroundSpan, LiveSensors, OverviewActivity, PerceptionPlugin, SensorSwitches,
};
use cyberspine_ipc::{DailyCount, EpisodeKind, PendingProposalCountBucket, UiResidentStatus};
use cyberspine_ipc::{ResidentState as IpcResidentState, WeeklyCountsBucket, WeeklyDayCounts};
use cyberspine_ui::daily_focus::{DailyFocusCountsInput, daily_focus_counts_line};
use cyberspine_ui::fluent_tokens::FluentTheme;
use cyberspine_ui::resident_status::{
    DraftAbsenceReason, LastEpisodeKind, PendingProposalBucket, ResidentState, ResidentStatusInput,
};
use cyberspine_ui::situation::SituationView;
use cyberspine_ui::status_window::{StatusWindowInput, StatusWindowSource};
use cyberspine_ui::weekly_focus::{
    FocusCountBucket, FocusCountsKind, RecordedDays, WeeklyFocusCountsInput,
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Live {
    pub(super) recording: ControlState,
    pub(super) enabled: bool,
    pub(super) foreground: Option<ForegroundSpan>,
    // Earlier snapshots omit this field, while a v3 read without a fresh sample sends null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sensors: Option<Option<LiveSensors>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) plugins: Option<Vec<PerceptionPlugin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sensor_switches: Option<SensorSwitches>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) fresh_for_ms: Option<u16>,
}

impl Live {
    pub(super) fn from_activity(overview: &OverviewActivity, read_sensors: bool) -> Self {
        Self {
            recording: overview.recording,
            enabled: overview.foreground_enabled,
            foreground: overview.foreground.clone(),
            sensors: read_sensors.then_some(overview.sensors),
            plugins: overview.plugins.clone(),
            sensor_switches: overview.sensor_switches,
            fresh_for_ms: overview.fresh_for_ms,
        }
    }
}

#[derive(Serialize)]
pub(super) struct OverviewCards {
    situation: CardLine<&'static str>,
    draft: CardLine<&'static str>,
    weekly: CardLine<String>,
    days: Vec<String>,
}

#[derive(Serialize)]
struct CardLine<T> {
    text: T,
    stale_text: Option<T>,
}

impl From<UiResidentStatus> for OverviewCards {
    fn from(status: UiResidentStatus) -> Self {
        let now = Instant::now();
        let input = StatusWindowInput {
            situation: status.situation,
            escalation_draft: status.escalation_draft,
            status: Some(ResidentStatusInput {
                state: match status.state {
                    IpcResidentState::Running => ResidentState::Running,
                    IpcResidentState::Paused => ResidentState::Paused,
                },
                pending_proposals: match status.pending_proposal_count_bucket {
                    PendingProposalCountBucket::Zero => PendingProposalBucket::Zero,
                    PendingProposalCountBucket::One => PendingProposalBucket::One,
                    PendingProposalCountBucket::TwoOrMore => PendingProposalBucket::TwoOrMore,
                },
                last_episode: match status.last_episode_kind {
                    None => LastEpisodeKind::None,
                    Some(EpisodeKind::Fact) => LastEpisodeKind::Fact,
                    Some(EpisodeKind::Hypothesis) => LastEpisodeKind::Hypothesis,
                    Some(EpisodeKind::Proposal) => LastEpisodeKind::Proposal,
                    Some(EpisodeKind::Approval) => LastEpisodeKind::Approval,
                    Some(EpisodeKind::ActionResult) => LastEpisodeKind::ActionResult,
                },
                perception_freshness: status.perception_freshness,
                draft_absence_reason: status.draft_absence_reason,
                weekly_counts: weekly_input(status.weekly_counts),
                daily_counts: Default::default(),
            }),
            ..StatusWindowInput::default()
        };
        let source = StatusWindowSource::received(input, now);
        // Project the expiry messages through the same view as a live status.
        // Only those messages need to survive a failed refresh in WinUI.
        let deadline = source.fresh_until(now).expect("received resident status");
        let stale_situation = source.situation(deadline);
        let current = source.resident(now, FluentTheme::Light);
        let stale = source.resident(deadline, FluentTheme::Light);
        let summary = source.escalation_draft_line(now);
        let known_draft = summary.is_some()
            || matches!(
                status.draft_absence_reason,
                DraftAbsenceReason::NoDraft
                    | DraftAbsenceReason::Expired
                    | DraftAbsenceReason::Present
            );
        let days = match status.weekly_counts {
            WeeklyCountsBucket::Counts(week)
                if current.weekly_counts_line.kind == FocusCountsKind::Recorded =>
            {
                week.days()
                    .iter()
                    .rev()
                    .enumerate()
                    .map(|(ago, day)| day_line(ago, *day))
                    .collect()
            }
            _ => Vec::new(),
        };
        Self {
            situation: CardLine {
                text: source.situation(now).sentence(),
                stale_text: (stale_situation == SituationView::Stale)
                    .then(|| stale_situation.sentence()),
            },
            draft: CardLine {
                text: summary.unwrap_or_else(|| draft_detail(current.lines[4])),
                stale_text: known_draft.then(|| draft_detail(stale.lines[4])),
            },
            weekly: CardLine {
                text: current.weekly_counts_line.text,
                stale_text: (stale.weekly_counts_line.kind == FocusCountsKind::Stale)
                    .then_some(stale.weekly_counts_line.text),
            },
            days,
        }
    }
}

fn draft_detail(line: &str) -> &str {
    line.strip_prefix("情况说明 · ").unwrap_or(line)
}

fn focus_count(count: DailyCount) -> Option<FocusCountBucket> {
    FocusCountBucket::from_count_and_cap(count.count(), count.is_capped())
}

fn weekly_input(bucket: WeeklyCountsBucket) -> WeeklyFocusCountsInput {
    match bucket {
        WeeklyCountsBucket::NoData {} => WeeklyFocusCountsInput::NoData,
        WeeklyCountsBucket::Unknown {} => WeeklyFocusCountsInput::Unknown,
        WeeklyCountsBucket::Counts(week) => {
            let (Some(days), Some(sensed), Some(quiet), Some(escalated)) = (
                RecordedDays::new(week.recorded_days()),
                focus_count(week.rounds()),
                focus_count(week.quiet()),
                focus_count(week.escalated()),
            ) else {
                return WeeklyFocusCountsInput::Unknown;
            };
            WeeklyFocusCountsInput::Recorded {
                days,
                sensed,
                quiet,
                escalated,
            }
        }
    }
}

fn day_line(ago: usize, day: WeeklyDayCounts) -> String {
    let label = match ago {
        0 => "今天".into(),
        1 => "昨天".into(),
        _ => format!("{ago} 天前"),
    };
    let input = match day {
        WeeklyDayCounts::NoData {} => DailyFocusCountsInput::NoData,
        WeeklyDayCounts::Counts {
            rounds,
            quiet,
            escalated,
        } => {
            let (Some(rounds), Some(quiet), Some(escalated)) = (
                focus_count(rounds),
                focus_count(quiet),
                focus_count(escalated),
            ) else {
                return format!("{label}的计数暂不可用。");
            };
            DailyFocusCountsInput::Recorded {
                sensed: rounds,
                quiet,
                escalated,
            }
        }
    };
    let day_text = daily_focus_counts_line(input).text;
    day_text.replacen("今天", &label, 1)
}
