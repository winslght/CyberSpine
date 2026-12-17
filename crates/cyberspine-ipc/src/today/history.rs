//! Bounded read projections for the WinUI history views.

use super::{ActivitySegment, AppTotal, BEIJING_OFFSET_MS, DAY_MS};
use crate::{Connector, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub const MAX_PAGE_REPLY: usize = 42 * 1024;
pub const MAX_SUMMARY_REPLY: usize = 2 * 1024;
pub const MAX_PAGE_SIZE: usize = 200;
pub const MAX_SUMMARY_APPS: usize = 5;
// A page can include gaps as well as app/lock rows across two Beijing dates.
pub const MAX_HISTORY_SEGMENTS: usize = 4 * super::summary::MAX_SEGMENTS;

/// Absolute Unix milliseconds for a Beijing (UTC+08:00) time window.
/// The start is inclusive and the end is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityRange {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl ActivityRange {
    pub fn valid(self) -> bool {
        self.start_ms < self.end_ms && Self::beijing_day_start(self.start_ms).is_some()
    }

    pub fn beijing_day_start(at_ms: i64) -> Option<i64> {
        let since_midnight = (at_ms.rem_euclid(DAY_MS) + BEIJING_OFFSET_MS) % DAY_MS;
        at_ms.checked_sub(since_midnight)
    }

    pub fn clip(self, start_ms: i64, end_ms: i64) -> Option<Self> {
        let start_ms = start_ms.max(self.start_ms);
        let end_ms = end_ms.min(self.end_ms);
        (start_ms < end_ms).then_some(Self { start_ms, end_ms })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapCategory {
    NotRunning,
    Discarded,
    CollectionError,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    Locked,
    Idle,
    Paused,
    ForegroundDisabled,
    ResidentStopped,
    ShortApp,
    WriteFailed,
    ForegroundUnavailable,
    SessionUnavailable,
    PollFailed,
    SamplingInterrupted,
    MissingEvidence,
    WritePending,
}

impl GapReason {
    pub fn category(self) -> GapCategory {
        match self {
            Self::Locked
            | Self::Idle
            | Self::Paused
            | Self::ForegroundDisabled
            | Self::ResidentStopped => GapCategory::NotRunning,
            Self::ShortApp | Self::WriteFailed => GapCategory::Discarded,
            Self::ForegroundUnavailable
            | Self::SessionUnavailable
            | Self::PollFailed
            | Self::WritePending => GapCategory::CollectionError,
            Self::SamplingInterrupted | Self::MissingEvidence => GapCategory::Unknown,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GapTotals {
    pub not_running_ms: u64,
    pub discarded_ms: u64,
    pub collection_error_ms: u64,
}

impl GapTotals {
    pub fn add(&mut self, reason: GapReason, duration_ms: u64) {
        let total = match reason.category() {
            GapCategory::NotRunning => &mut self.not_running_ms,
            GapCategory::Discarded => &mut self.discarded_ms,
            GapCategory::CollectionError => &mut self.collection_error_ms,
            GapCategory::Unknown => return,
        };
        *total += duration_ms;
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistorySegment {
    pub app: Option<String>,
    pub start_ms: i64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_reason: Option<GapReason>,
}

impl From<ActivitySegment> for HistorySegment {
    fn from(segment: ActivitySegment) -> Self {
        Self {
            gap_reason: segment.app.is_none().then_some(GapReason::Locked),
            app: segment.app,
            start_ms: segment.start_ms,
            duration_ms: segment.duration_ms,
        }
    }
}

impl HistorySegment {
    pub fn end_ms(&self) -> i64 {
        self.start_ms.saturating_add_unsigned(self.duration_ms)
    }

    pub fn gap(range: ActivityRange, reason: GapReason) -> Self {
        Self {
            app: None,
            start_ms: range.start_ms,
            duration_ms: range.end_ms.abs_diff(range.start_ms),
            gap_reason: Some(reason),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryQuery {
    Summary {
        day_start_ms: Option<i64>,
    },
    /// Latest classified rows for the overview, in timeline order.
    Recent,
    Page {
        day_start_ms: i64,
        app: Option<String>,
        #[serde(default)]
        scope: HistoryScope,
        offset: usize,
        limit: usize,
        snapshot: Option<HistorySnapshot>,
    },
    Range {
        range: ActivityRange,
        app: Option<String>,
        #[serde(default)]
        scope: HistoryScope,
        offset: usize,
        limit: usize,
        snapshot: Option<HistorySnapshot>,
    },
    /// Return the ordinary timeline page containing this instant in the day snapshot.
    Locate {
        at_ms: i64,
        limit: usize,
        snapshot: HistorySnapshot,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryScope {
    #[default]
    Recorded,
    Active,
    Locked,
    Unassigned,
    Timeline,
    NotRunning,
    Discarded,
    CollectionError,
    Unknown,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistorySnapshot {
    pub as_of_ms: i64,
    pub revision: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryBounds {
    pub day_start_ms: i64,
    pub retained_from_day_start_ms: i64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryReply {
    Unavailable {},
    OutsideRetention {
        bounds: HistoryBounds,
    },
    NoRecords {
        bounds: HistoryBounds,
    },
    Changed {
        bounds: HistoryBounds,
    },
    Summary {
        bounds: HistoryBounds,
        snapshot: HistorySnapshot,
        recorded_segments: usize,
        active_ms: u64,
        locked_ms: u64,
        unassigned_ms: u64,
        #[serde(default)]
        gaps: GapTotals,
        longest_active_ms: Option<u64>,
        apps: Vec<AppTotal>,
        more_apps: bool,
    },
    Page {
        bounds: HistoryBounds,
        snapshot: HistorySnapshot,
        segments: Vec<HistorySegment>,
        offset: usize,
        total: usize,
        has_more: bool,
    },
}

pub fn valid_app(app: &str) -> bool {
    // Matches the persisted foreground basename from desktop sensing.
    !app.is_empty()
        && app.len() <= 128
        && app.trim() == app
        && !matches!(app, "." | "..")
        && !app.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && !app.chars().any(char::is_control)
}

pub type HistoryPage<'a> = (
    Option<&'a str>,
    HistoryScope,
    usize,
    usize,
    Option<&'a HistorySnapshot>,
);

impl HistoryQuery {
    pub fn valid(&self) -> bool {
        let aligned = |day| {
            ActivityRange::beijing_day_start(day) == Some(day) && day.checked_add(DAY_MS).is_some()
        };
        let range = match self {
            Self::Summary { day_start_ms } => return day_start_ms.is_none_or(aligned),
            Self::Recent => return true,
            Self::Locate {
                at_ms,
                limit,
                snapshot,
            } => {
                return (1..=MAX_PAGE_SIZE).contains(limit)
                    && ActivityRange::beijing_day_start(*at_ms).is_some_and(|day| {
                        day.checked_add(DAY_MS).is_some_and(|end| {
                            (day..=end).contains(&snapshot.as_of_ms) && *at_ms < snapshot.as_of_ms
                        })
                    })
                    && snapshot.valid_revision();
            }
            Self::Page { day_start_ms, .. } if aligned(*day_start_ms) => ActivityRange {
                start_ms: *day_start_ms,
                end_ms: day_start_ms + DAY_MS,
            },
            Self::Range { range, .. } if range.valid() => *range,
            _ => return false,
        };
        let Some((app, scope, offset, limit, snapshot)) = self.page() else {
            return false;
        };
        (1..=MAX_PAGE_SIZE).contains(&limit)
            && offset <= MAX_HISTORY_SEGMENTS
            && app.is_none_or(valid_app)
            && (app.is_none() || matches!(scope, HistoryScope::Recorded | HistoryScope::Active))
            && (offset == 0 || snapshot.is_some())
            && snapshot.is_none_or(|snapshot| {
                (range.start_ms..=range.end_ms).contains(&snapshot.as_of_ms)
                    && snapshot.valid_revision()
            })
    }

    pub fn page(&self) -> Option<HistoryPage<'_>> {
        match self {
            Self::Summary { .. } | Self::Locate { .. } | Self::Recent => None,
            Self::Page {
                app,
                scope,
                offset,
                limit,
                snapshot,
                ..
            }
            | Self::Range {
                app,
                scope,
                offset,
                limit,
                snapshot,
                ..
            } => Some((app.as_deref(), *scope, *offset, *limit, snapshot.as_ref())),
        }
    }

    pub const fn reply_limit(&self) -> usize {
        match self {
            Self::Summary { .. } => MAX_SUMMARY_REPLY,
            Self::Recent => super::MAX_ACTIVITY_REPLY,
            Self::Page { .. } | Self::Range { .. } | Self::Locate { .. } => MAX_PAGE_REPLY,
        }
    }

    pub(crate) fn accepts(&self, reply: &HistoryReply) -> bool {
        match (self, reply) {
            (Self::Summary { .. }, HistoryReply::Summary { apps, .. }) => {
                apps.len() <= MAX_SUMMARY_APPS && apps.iter().all(|app| valid_app(&app.app))
            }
            (
                Self::Recent,
                HistoryReply::Page {
                    segments,
                    offset,
                    total,
                    has_more: false,
                    ..
                },
            ) => {
                *total <= MAX_HISTORY_SEGMENTS
                    && segments.len() == (*total).min(super::MAX_RECENT_SEGMENTS)
                    && *offset == *total - segments.len()
                    && segments
                        .iter()
                        .all(|segment| segment.app.as_deref().is_none_or(valid_app))
            }
            (
                Self::Page { limit, .. } | Self::Range { limit, .. } | Self::Locate { limit, .. },
                HistoryReply::Page {
                    bounds,
                    snapshot,
                    segments,
                    offset,
                    total,
                    has_more,
                    ..
                },
            ) => {
                *total <= MAX_HISTORY_SEGMENTS
                    && *offset <= MAX_HISTORY_SEGMENTS
                    && segments.len() == total.saturating_sub(*offset).min(*limit)
                    && *has_more == (*offset + segments.len() < *total)
                    && segments
                        .iter()
                        .all(|segment| segment.app.as_deref().is_none_or(valid_app))
                    && match self {
                        Self::Locate {
                            at_ms,
                            snapshot: expected,
                            ..
                        } => {
                            snapshot == expected
                                && ActivityRange::beijing_day_start(*at_ms)
                                    == Some(bounds.day_start_ms)
                                && offset.is_multiple_of(*limit)
                                && segments.iter().any(|segment| {
                                    (segment.start_ms..segment.end_ms()).contains(at_ms)
                                })
                        }
                        _ => self
                            .page()
                            .is_some_and(|(_, _, expected, _, _)| *offset == expected),
                    }
            }
            (
                _,
                HistoryReply::Unavailable {}
                | HistoryReply::OutsideRetention { .. }
                | HistoryReply::NoRecords { .. }
                | HistoryReply::Changed { .. },
            ) => true,
            _ => false,
        }
    }
}

impl HistorySnapshot {
    fn valid_revision(&self) -> bool {
        self.revision.len() == 16 && self.revision.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HistoryMethod {
    ActivityHistory,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryFrame {
    pub version: u8,
    pub token: Token,
    method: HistoryMethod,
    pub history: HistoryQuery,
}

impl<C: Connector> ReadClient<C> {
    pub fn activity_history(&self, query: HistoryQuery) -> Option<HistoryReply> {
        if self.role != Role::Ui || !query.valid() {
            return None;
        }
        let request = HistoryFrame {
            version: VERSION,
            token: self.token,
            method: HistoryMethod::ActivityHistory,
            history: query,
        };
        match self
            .exchange(&request, self.timeout, request.history.reply_limit())
            .ok()?
        {
            View::ActivityHistory(reply) if request.history.accepts(&reply) => Some(reply),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
