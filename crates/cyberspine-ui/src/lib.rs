//! Presentation only. No telemetry payloads, policy, approval tokens or IPC.
use cyberspine_core::{Availability, RiskLevel, TimestampMs};

pub mod ask;
pub mod confirmation;
pub mod daily_focus;
pub mod escalation_draft;
pub mod fluent_tokens;
mod focus_counts;
pub mod overview;
pub mod preview;
pub mod resident_status;
pub mod runtime_log;
pub mod settings_confirmation;
pub mod shell;
pub mod situation;
pub mod status_poller;
pub mod status_window;
pub mod weekly_focus;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Status,
    Sensing,
    Context,
    Settings,
}

impl Page {
    pub const ALL: [Self; 4] = [Self::Status, Self::Sensing, Self::Context, Self::Settings];

    pub fn title(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Sensing => "Sensing & Permissions",
            Self::Context => "Context & Audit",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Default)]
pub struct Status {
    // Missing counts mean the agent could not be reached.
    pub pending: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Permission {
    #[default]
    Unknown,
    Disabled,
    Enabled(Availability),
}

impl Permission {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Permission unknown",
            Self::Disabled => "Disabled by user",
            Self::Enabled(Availability::Observed) => "Enabled · observed",
            Self::Enabled(Availability::TemporarilyUnavailable) => {
                "Enabled · temporarily unavailable"
            }
            Self::Enabled(Availability::Unavailable) => "Enabled · unavailable",
        }
    }
}

#[derive(Default)]
pub struct Sensing {
    pub foreground: Permission,
    pub session: Permission,
    pub load: Permission,
}

#[derive(Default)]
pub struct ContextAudit {
    pub snapshot: Option<SnapshotCounts>,
    pub last_share: Option<Share>,
}

pub struct SnapshotCounts {
    pub facts: usize,
    pub hypotheses: usize,
}

/// Only pre-reviewed display labels belong here.
pub struct Share {
    pub recipient: &'static str,
    pub purpose: &'static str,
    pub at_ms: TimestampMs,
}

#[derive(Default)]
pub struct Settings {
    pub opaque: bool,
}

#[derive(Default)]
pub struct Dashboard {
    pub page: Page,
    pub status: Status,
    pub sensing: Sensing,
    pub context: ContextAudit,
    pub settings: Settings,
}

impl Dashboard {
    pub fn lines(&self) -> Vec<String> {
        match self.page {
            Page::Status => match self.status.pending {
                Some(count) => vec![format!("Awaiting review · {count}")],
                None => vec![
                    "Agent disconnected".into(),
                    "Pending decisions unknown".into(),
                ],
            },
            Page::Sensing => vec![
                format!("Foreground app · {}", self.sensing.foreground.label()),
                format!("Idle, lock and power · {}", self.sensing.session.label()),
                format!("System load · {}", self.sensing.load.label()),
                "Read only · changes require the resident agent".into(),
            ],
            Page::Context => vec![
                match &self.context.snapshot {
                    Some(s) => format!("Facts · {}    Hypotheses · {}", s.facts, s.hypotheses),
                    None => "Context unavailable".into(),
                },
                match &self.context.last_share {
                    Some(s) => format!(
                        "Last share · {} · {} · {} ms since Unix epoch",
                        s.recipient, s.purpose, s.at_ms
                    ),
                    None => "Sharing history unavailable".into(),
                },
            ],
            Page::Settings => vec![
                "Theme · system preference requested".into(),
                if self.settings.opaque {
                    "Backdrop · opaque requested"
                } else {
                    "Backdrop · Mica requested"
                }
                .into(),
                "Preview only · preferences are not saved".into(),
            ],
        }
    }
}

/// A display card cannot authorize execution. Agent binding and policy are
/// required before introducing any affirmative control.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Confirmation {
    #[default]
    Closed,
    Reviewing {
        proposal_id: u64,
        workspace_id: u64,
        risk: RiskLevel,
        expires_at_ms: TimestampMs,
    },
    Expired,
}

impl Confirmation {
    pub fn refresh(&mut self, connected: bool, now_ms: TimestampMs) {
        if !connected {
            *self = Self::Closed;
        } else if let Self::Reviewing { expires_at_ms, .. } = self
            && now_ms >= *expires_at_ms
        {
            *self = Self::Expired;
        }
    }

    pub fn dismiss(&mut self) {
        *self = Self::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_is_neither_empty_nor_disabled() {
        let mut ui = Dashboard::default();
        assert_eq!(ui.page, Page::Status);
        assert!(ui.lines()[1].contains("unknown"));
        ui.status.pending = Some(0);
        assert_eq!(ui.lines(), ["Awaiting review · 0"]);
        ui.page = Page::Sensing;
        assert!(ui.lines()[..3].iter().all(|s| s.contains("unknown")));
        ui.sensing.load = Permission::Disabled;
        assert!(ui.lines()[2].contains("Disabled"));
        assert!(ui.lines()[0].contains("unknown"));
    }

    #[test]
    fn permissions_keep_all_health_states_distinct() {
        use Availability::*;
        let labels =
            [Observed, TemporarilyUnavailable, Unavailable].map(|a| Permission::Enabled(a).label());
        assert_eq!(
            labels,
            [
                "Enabled · observed",
                "Enabled · temporarily unavailable",
                "Enabled · unavailable"
            ]
        );
    }

    #[test]
    fn context_and_audit_have_independent_coverage() {
        let mut ui = Dashboard {
            page: Page::Context,
            ..Default::default()
        };
        assert!(ui.lines().iter().all(|s| s.contains("unavailable")));
        ui.context.snapshot = Some(SnapshotCounts {
            facts: 3,
            hypotheses: 1,
        });
        assert_eq!(ui.lines()[0], "Facts · 3    Hypotheses · 1");
        assert!(ui.lines()[1].contains("unavailable"));
        ui.context.last_share = Some(Share {
            recipient: "Local mind",
            purpose: "Review",
            at_ms: 42,
        });
        assert!(ui.lines()[1].contains("Local mind · Review · 42"));
    }

    #[test]
    fn settings_report_request_only() {
        let mut ui = Dashboard {
            page: Page::Settings,
            ..Default::default()
        };
        assert!(ui.lines()[1].contains("Mica requested"));
        ui.settings.opaque = true;
        assert!(ui.lines()[1].contains("opaque requested"));
    }

    fn review() -> Confirmation {
        Confirmation::Reviewing {
            proposal_id: 7,
            workspace_id: 4,
            risk: RiskLevel::Medium,
            expires_at_ms: 10,
        }
    }

    #[test]
    fn expiry_is_inclusive_and_clock_rollback_cannot_reopen() {
        let mut state = review();
        state.refresh(true, 9);
        assert_eq!(state, review());
        state.refresh(true, 10);
        state.refresh(true, 8);
        assert_eq!(state, Confirmation::Expired);
    }

    #[test]
    fn dismiss_or_disconnect_drops_review_even_after_reconnect() {
        for disconnect in [true, false] {
            let mut state = review();
            if disconnect {
                state.refresh(false, 1);
            } else {
                state.dismiss();
            }
            state.refresh(true, 2);
            assert_eq!(state, Confirmation::Closed);
        }
    }
}
