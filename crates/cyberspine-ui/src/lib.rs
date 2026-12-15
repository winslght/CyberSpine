//! Presentation only. No telemetry payloads, policy, approval tokens or IPC.
use cyberspine_core::{RiskLevel, TimestampMs};

pub mod ask;
pub mod confirmation;
pub mod daily_focus;
pub mod escalation_draft;
pub mod fluent_tokens;
mod focus_counts;
pub mod overview;
pub mod resident_status;
pub mod runtime_log;
pub mod settings_confirmation;
pub mod shell;
pub mod situation;
pub mod status_poller;
pub mod status_window;
pub mod weekly_focus;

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
