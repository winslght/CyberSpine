//! Bounded read projections for the WinUI history views.

use super::{ActivitySegment, AppTotal, BEIJING_OFFSET_MS, DAY_MS};
use crate::{Connector, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub const MAX_PAGE_REPLY: usize = 42 * 1024;
pub const MAX_SUMMARY_REPLY: usize = 2 * 1024;
pub const MAX_PAGE_SIZE: usize = 200;
pub const MAX_SUMMARY_APPS: usize = 5;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryQuery {
    Summary {
        day_start_ms: Option<i64>,
    },
    Page {
        day_start_ms: i64,
        app: Option<String>,
        #[serde(default)]
        scope: HistoryScope,
        offset: usize,
        limit: usize,
        snapshot: Option<HistorySnapshot>,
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
        longest_active_ms: Option<u64>,
        apps: Vec<AppTotal>,
        more_apps: bool,
    },
    Page {
        bounds: HistoryBounds,
        snapshot: HistorySnapshot,
        segments: Vec<ActivitySegment>,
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

impl HistoryQuery {
    pub fn valid(&self) -> bool {
        let aligned = |day: i64| {
            day.rem_euclid(DAY_MS) == DAY_MS - BEIJING_OFFSET_MS
                && day.checked_add(DAY_MS).is_some()
        };
        match self {
            Self::Summary { day_start_ms } => day_start_ms.is_none_or(aligned),
            Self::Page {
                day_start_ms,
                app,
                scope,
                offset,
                limit,
                snapshot,
            } => {
                aligned(*day_start_ms)
                    && (1..=MAX_PAGE_SIZE).contains(limit)
                    && *offset <= super::summary::MAX_SEGMENTS
                    && app.as_deref().is_none_or(valid_app)
                    && (app.is_none()
                        || matches!(scope, HistoryScope::Recorded | HistoryScope::Active))
                    && (*offset == 0 || snapshot.is_some())
                    && snapshot.as_ref().is_none_or(|snapshot| {
                        (*day_start_ms..=day_start_ms.saturating_add(DAY_MS))
                            .contains(&snapshot.as_of_ms)
                            && snapshot.revision.len() == 16
                            && snapshot
                                .revision
                                .bytes()
                                .all(|byte| byte.is_ascii_hexdigit())
                    })
            }
        }
    }

    pub const fn reply_limit(&self) -> usize {
        match self {
            Self::Summary { .. } => MAX_SUMMARY_REPLY,
            Self::Page { .. } => MAX_PAGE_REPLY,
        }
    }

    pub(crate) fn accepts(&self, reply: &HistoryReply) -> bool {
        match (self, reply) {
            (Self::Summary { .. }, HistoryReply::Summary { apps, .. }) => {
                apps.len() <= MAX_SUMMARY_APPS && apps.iter().all(|app| valid_app(&app.app))
            }
            (
                Self::Page { offset, limit, .. },
                HistoryReply::Page {
                    segments,
                    offset: returned_offset,
                    total,
                    has_more,
                    ..
                },
            ) => {
                offset == returned_offset
                    && *total <= super::summary::MAX_SEGMENTS
                    && segments.len() == total.saturating_sub(*offset).min(*limit)
                    && *has_more == (*offset + segments.len() < *total)
                    && segments
                        .iter()
                        .all(|segment| segment.app.as_deref().is_none_or(valid_app))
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
