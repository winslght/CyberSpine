//! Bounded read-side context from the existing collector and recording controls.

use super::{Clock, clock, control::Control, elapsed_ms, today::Timeline};
use cyberspine_agent::resident::SourceId;
use cyberspine_ipc::SituationStatus;
use cyberspine_ipc::today::{
    ActivityChange, ActivityChangeKind, ForegroundSpan, LiveSensors, MAX_OVERVIEW_CHANGES,
    OverviewActivity, TodayActivity, TodayActivityProvider,
    history::{HistoryQuery, HistoryReply},
    summary::DailySummary,
};
use std::{collections::VecDeque, sync::Arc};

const FRESH_MS: i64 = 5_000;
const CHANGE_RETENTION_MS: i64 = 86_400_000;

#[derive(Default)]
pub(super) struct RecentActivity {
    foreground: Option<(ForegroundSpan, i64)>,
    changes: VecDeque<ActivityChange>,
    situation: Option<SituationStatus>,
    live: Option<(i64, LiveSensors)>,
}

impl RecentActivity {
    pub(super) fn reset(&mut self) {
        self.foreground = None;
        self.situation = None;
        self.live = None;
    }

    pub(super) fn observe_sensors(&mut self, tick: i64, sensors: LiveSensors) {
        self.live = Some((tick, sensors));
    }

    fn live_sensors(&self, now: Clock, tick: i64) -> Option<LiveSensors> {
        let (last, sensors) = self.live?;
        let wall_age = now.unix_ms.saturating_sub(sensors.observed_ms?);
        let tick_age = tick.saturating_sub(last);
        ((0..FRESH_MS).contains(&tick_age) && (0..FRESH_MS).contains(&wall_age)).then_some(sensors)
    }

    pub(super) fn observe_situation(&mut self, now: Clock, situation: Option<SituationStatus>) {
        if self.situation != situation {
            self.situation = situation;
            if let Some(status) = situation {
                self.record(now, ActivityChangeKind::RuleJudgement { status });
            }
        }
    }

    pub(super) fn retain(&mut self, now: Clock) {
        self.changes.retain(|change| {
            (0..CHANGE_RETENTION_MS).contains(&now.unix_ms.saturating_sub(change.at_ms))
        });
    }

    pub(super) fn observe(&mut self, now: Clock, tick: i64, app: Option<&str>) {
        let prior = self.foreground.take();
        let Some(app) = app else { return };
        if let Some((mut previous, last_tick)) = prior {
            let elapsed = tick.saturating_sub(last_tick);
            let wall_elapsed = now.unix_ms.saturating_sub(previous.observed_ms);
            if (1..FRESH_MS).contains(&elapsed) && wall_elapsed.abs_diff(elapsed) < 500 {
                if previous.app == app {
                    previous.observed_ms = now.unix_ms;
                    previous.duration_ms = previous.duration_ms.saturating_add(elapsed as u64);
                    self.foreground = Some((previous, tick));
                    return;
                }
                self.record(
                    now,
                    ActivityChangeKind::Foreground {
                        from: previous.app,
                        to: app.to_owned(),
                    },
                );
            }
        }
        self.foreground = Some((
            ForegroundSpan {
                app: app.to_owned(),
                started_ms: now.unix_ms,
                observed_ms: now.unix_ms,
                duration_ms: 0,
            },
            tick,
        ));
    }

    pub(super) fn record(&mut self, now: Clock, kind: ActivityChangeKind) {
        if self.changes.len() == MAX_OVERVIEW_CHANGES {
            self.changes.pop_front();
        }
        self.changes.push_back(ActivityChange {
            at_ms: now.unix_ms,
            kind,
        });
    }
}

pub(super) struct Reads {
    pub control: Arc<Control>,
    pub timeline: Option<Arc<Timeline>>,
    pub start: std::time::Instant,
}

impl TodayActivityProvider for Reads {
    fn today_activity(&self) -> Option<TodayActivity> {
        Some(self.timeline.as_ref()?.distribution(clock()?)?.activity)
    }

    fn daily_activity_summary(&self) -> Option<DailySummary> {
        self.timeline.as_ref()?.daily_activity_summary()
    }

    fn activity_history(&self, query: &HistoryQuery) -> Option<HistoryReply> {
        self.timeline.as_ref()?.activity_history(query)
    }

    fn overview_activity(&self) -> Option<OverviewActivity> {
        let (now, mut overview) = {
            let (host, mut gate) = self.control.lock().ok()?;
            let now = clock()?;
            gate.recent.retain(now);
            let tick = elapsed_ms(self.start);
            let foreground = gate.recent.foreground.as_ref().filter(|(span, last)| {
                gate.running()
                    && host.foreground_at(*last).is_some()
                    && (0..FRESH_MS).contains(&tick.saturating_sub(*last))
                    && (0..FRESH_MS).contains(&now.unix_ms.saturating_sub(span.observed_ms))
            });
            let overview = OverviewActivity {
                recording: gate.state(),
                foreground_enabled: host.policy().enabled(SourceId::ForegroundApp),
                sensors: if gate.running() {
                    gate.recent.live_sensors(now, tick)
                } else {
                    None
                },
                foreground: foreground.map(|(span, _)| span.clone()),
                distribution: None,
                changes: gate.recent.changes.iter().rev().cloned().collect(),
            };
            (now, overview)
        };
        overview.distribution = self
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.distribution(now));
        Some(overview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_sensors_require_a_recent_sample_and_disappear_on_reset() {
        let mut recent = RecentActivity::default();
        let base = 20_000;
        let clock = |age| Clock {
            unix_ms: base + age,
            offset_minutes_east: 0,
        };
        assert_eq!(recent.live_sensors(clock(0), 10), None);
        let sensors = LiveSensors {
            idle_enabled: true,
            wifi_enabled: true,
            wifi_connected: None,
            power_enabled: false,
            screen_enabled: Some(false),
            observed_ms: Some(base),
        };
        recent.observe_sensors(10, sensors);
        assert_eq!(recent.live_sensors(clock(4_999), 5_009), Some(sensors));
        for (wall_age, tick) in [(5_000, 5_009), (4_999, 5_010), (-1, 11), (1, 9)] {
            assert_eq!(recent.live_sensors(clock(wall_age), tick), None);
        }
        recent.reset();
        assert_eq!(recent.live_sensors(clock(5), 15), None);
    }

    #[test]
    fn reports_observed_switches_and_breaks_continuity_without_a_sample() {
        let mut recent = RecentActivity::default();
        let mut observe = |tick, app| {
            recent.observe(
                Clock {
                    unix_ms: 10_000 + tick,
                    offset_minutes_east: 0,
                },
                tick,
                app,
            )
        };
        for (tick, app) in [
            (1_000, Some("Editor.exe")),
            (2_000, Some("Browser.exe")),
            (3_000, None),
            (4_000, Some("Terminal.exe")),
            (5_000, Some("Terminal.exe")),
        ] {
            observe(tick, app);
        }
        let span = &recent.foreground.as_ref().unwrap().0;
        assert_eq!(span.app, "Terminal.exe");
        assert_eq!(span.started_ms, 14_000);
        assert_eq!(span.duration_ms, 1_000);
        let now = Clock {
            unix_ms: 15_000,
            offset_minutes_east: 0,
        };
        let status = SituationStatus::QuietContextClear;
        recent.observe_situation(now, Some(status));
        recent.observe_situation(now, Some(status));
        assert_eq!(
            recent.changes.into_iter().collect::<Vec<_>>(),
            [
                ActivityChange {
                    at_ms: 12_000,
                    kind: ActivityChangeKind::Foreground {
                        from: "Editor.exe".into(),
                        to: "Browser.exe".into(),
                    },
                },
                ActivityChange {
                    at_ms: 15_000,
                    kind: ActivityChangeKind::RuleJudgement { status },
                },
            ]
        );
    }
}
