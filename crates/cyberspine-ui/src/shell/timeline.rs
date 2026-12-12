//! Read-only timeline for a fixed snapshot. No event payloads or clock access.
use super::{AuditKind, Resident, TIMELINE_CAP, TimelineEntry};
use cyberspine_core::{Availability, PrivacyLevel, TimestampMs};
use std::{cmp::Reverse, collections::BinaryHeap};

pub const MAX_SUMMARY_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Sensing,
    Cognition,
    Proposal,
    Confirmation,
    Action,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// Metadata only. Never pass raw subjects, details or payloads, even for public events.
/// Deliberately omit Debug so a rejected summary cannot appear in diagnostics.
#[derive(Clone, Copy)]
pub struct Event<'a> {
    pub at_ms: TimestampMs,
    pub category: Category,
    pub severity: Severity,
    pub privacy: PrivacyLevel,
    pub redacted_summary: &'a str,
    pub correlation_id: Option<u64>,
    /// Status at event time, if known.
    pub resident: Option<Resident>,
}

impl Event<'static> {
    /// The audit record ID identifies a row, not a correlation across events.
    pub fn audit(entry: &TimelineEntry, privacy: PrivacyLevel) -> Self {
        use Category::*;
        use Severity::*;
        let (category, severity, redacted_summary) = match entry.kind {
            AuditKind::ContextRead => (Cognition, Info, "Context read"),
            AuditKind::DisclosureBlocked => (System, Warning, "Sharing blocked"),
            AuditKind::WorkspaceReview => (Confirmation, Info, "Workspace review"),
            AuditKind::RetentionSweep => (System, Info, "Retention sweep"),
            AuditKind::Other => (System, Info, "Other audit event"),
        };
        Self {
            at_ms: entry.at_ms,
            category,
            severity,
            privacy,
            redacted_summary,
            correlation_id: None,
            resident: None,
        }
    }

    pub fn sensing(at_ms: TimestampMs, status: Availability, privacy: PrivacyLevel) -> Self {
        let (severity, redacted_summary) = match status {
            Availability::Observed => (Severity::Info, "Sensing observed"),
            Availability::TemporarilyUnavailable => {
                (Severity::Warning, "Sensing temporarily unavailable")
            }
            Availability::Unavailable => (Severity::Error, "Sensing unavailable"),
        };
        Self {
            at_ms,
            category: Category::Sensing,
            severity,
            privacy,
            redacted_summary,
            correlation_id: None,
            resident: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Age {
    Future,
    Minutes(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Summary {
    Hidden,
    Label(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub age: Age,
    pub category: Category,
    pub severity: Severity,
    pub quiet: bool,
    pub summary: Summary,
    pub correlation_id: Option<u64>,
}

impl Event<'_> {
    fn project(&self, now_ms: TimestampMs) -> Row {
        let (summary, correlation_id) = match self.privacy {
            PrivacyLevel::Sensitive | PrivacyLevel::Restricted => (Summary::Hidden, None),
            PrivacyLevel::Public | PrivacyLevel::Internal => {
                let label = self
                    .redacted_summary
                    .chars()
                    .filter(|c| {
                        !c.is_control()
                            && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
                    .take(MAX_SUMMARY_CHARS)
                    .collect();
                (Summary::Label(label), self.correlation_id)
            }
        };
        Row {
            age: if self.at_ms > now_ms {
                Age::Future
            } else {
                Age::Minutes(now_ms.abs_diff(self.at_ms) / 60_000)
            },
            category: self.category,
            severity: self.severity,
            quiet: self.resident == Some(Resident::Quiet),
            summary,
            correlation_id,
        }
    }
}

/// Index of the last emitted event. Discard on snapshot replacement or reorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor(usize);

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub rows: Vec<Row>,
    pub next: Option<Cursor>,
}

/// Newest first, breaking ties by input order. Clamp requests to 1..=TIMELINE_CAP.
/// Reuse the same input slice and now_ms across pages.
pub fn page(
    events: &[Event<'_>],
    now_ms: TimestampMs,
    after: Option<Cursor>,
    limit: usize,
) -> Page {
    let limit = limit.clamp(1, TIMELINE_CAP);
    let key = |index: usize| (Reverse(events[index].at_ms), index);
    let start = match after {
        Some(Cursor(i)) if i >= events.len() => {
            return Page {
                rows: vec![],
                next: None,
            };
        }
        Some(Cursor(i)) => Some(key(i)),
        None => None,
    };

    // Keep only page keys, so even a large input never copies off-page summaries.
    let mut keys = BinaryHeap::with_capacity(limit + 1);
    let mut more = false;
    for i in 0..events.len() {
        let candidate = key(i);
        if start.is_some_and(|previous| candidate <= previous) {
            continue;
        }
        keys.push(candidate);
        if keys.len() > limit {
            keys.pop();
            more = true;
        }
    }
    let next = keys.peek().filter(|_| more).map(|&(_, i)| Cursor(i));
    let rows = keys
        .into_sorted_vec()
        .into_iter()
        .map(|(_, i)| events[i].project(now_ms))
        .collect();
    Page { rows, next }
}

#[cfg(test)]
mod tests;
