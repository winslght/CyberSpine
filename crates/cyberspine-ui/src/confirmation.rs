//! Local confirmation intent only. No agent credentials or execution authority.
#[path = "confirmation/card.rs"]
pub mod card;
#[path = "confirmation/review.rs"]
pub mod review;

use cyberspine_core::RiskLevel;
use std::time::{Duration, Instant};

pub const MIN_FOCUSED_AGE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    OpenWorkspace,
}

impl ActionKind {
    pub fn description_zh_cn(self) -> &'static str {
        match self {
            Self::OpenWorkspace => "打开已登记的工作区",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetClass {
    RegisteredWorkspace,
}

/// Already classified by the caller. Even a static string is not a target.
///
/// ```compile_fail
/// use cyberspine_ui::confirmation::{ActionKind, Summary};
/// use cyberspine_core::RiskLevel;
/// let _ = Summary {
///     action: ActionKind::OpenWorkspace,
///     target: "/private/project",
///     risk: RiskLevel::Medium,
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub action: ActionKind,
    pub target: TargetClass,
    pub risk: RiskLevel,
}

#[derive(Debug, PartialEq, Eq)]
pub struct View {
    pub summary: Summary,
    pub remaining: Duration,
    pub approve_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Presented,
    Approved,
    Rejected,
    Dismissed,
    Expired,
}

/// Consumed on each attempt, including attempts while disabled.
pub enum ApprovalGesture {
    ActivateApproveButton,
    KeyboardCtrlEnter,
}

/// No generic accept or default button.
///
/// ```compile_fail
/// use cyberspine_ui::confirmation::Event;
/// let _ = Event::Approve(true);
/// ```
pub enum Event {
    Refresh,
    FocusGained,
    FocusLost,
    Approve(ApprovalGesture),
    Reject,
    KeyboardReject,
    Dismiss,
    KeyboardEscape,
}

pub struct ConfirmationModel {
    summary: Summary,
    deadline: Instant,
    focused_since: Option<Instant>,
    last_seen: Instant,
    state: State,
}

impl ConfirmationModel {
    /// Presentation starts without focus. Inject times from one monotonic clock.
    pub fn present(summary: Summary, now: Instant, deadline: Instant) -> Self {
        let mut model = Self {
            summary,
            deadline,
            focused_since: None,
            last_seen: now,
            state: State::Presented,
        };
        model.handle(Event::Refresh, now);
        model
    }

    fn ready(&self, now: Instant) -> bool {
        self.focused_since
            .is_some_and(|start| now.saturating_duration_since(start) >= MIN_FOCUSED_AGE)
    }

    /// Refresh before rendering. Terminal outcomes remove the entire card.
    pub fn view(&mut self, now: Instant) -> Option<View> {
        if self.handle(Event::Refresh, now) != State::Presented {
            return None;
        }
        Some(View {
            summary: self.summary,
            remaining: self.deadline.duration_since(now),
            approve_enabled: self.ready(now),
        })
    }

    /// Check the deadline again at dispatch, even if the last view was enabled.
    pub fn handle(&mut self, event: Event, now: Instant) -> State {
        if self.state != State::Presented {
            return self.state;
        }
        // Fail closed if an injected clock goes backwards.
        if now < self.last_seen {
            self.state = State::Dismissed;
            return self.state;
        }
        self.last_seen = now;
        self.state = match event {
            _ if now >= self.deadline => State::Expired,
            Event::FocusGained => {
                self.focused_since.get_or_insert(now);
                State::Presented
            }
            Event::FocusLost => {
                self.focused_since = None;
                State::Presented
            }
            Event::Approve(_) if self.ready(now) => State::Approved,
            Event::Approve(_) | Event::Refresh => State::Presented,
            Event::Reject | Event::KeyboardReject => State::Rejected,
            Event::Dismiss | Event::KeyboardEscape => State::Dismissed,
        };
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ApprovalGesture::*;
    use Event::*;
    use State::*;

    const SUMMARY: Summary = Summary {
        action: ActionKind::OpenWorkspace,
        target: TargetClass::RegisteredWorkspace,
        risk: RiskLevel::Medium,
    };

    fn focused(start: Instant, deadline: Instant) -> ConfirmationModel {
        let mut model = ConfirmationModel::present(SUMMARY, start, deadline);
        assert_eq!(model.handle(FocusGained, start), Presented);
        model
    }

    #[test]
    fn approval_requires_continuous_focus_and_a_fresh_gesture() {
        let start = Instant::now();
        let focus = start + MIN_FOCUSED_AGE;
        let ready = focus + MIN_FOCUSED_AGE;
        let deadline = ready + MIN_FOCUSED_AGE;
        let mut model = ConfirmationModel::present(SUMMARY, start, deadline);
        assert_eq!(model.handle(Approve(KeyboardCtrlEnter), focus), Presented);
        model.handle(FocusGained, focus);
        let early = ready - Duration::from_nanos(1);
        assert!(!model.view(early).unwrap().approve_enabled);
        assert_eq!(
            model.handle(Approve(ActivateApproveButton), early),
            Presented
        );
        assert_eq!(
            model.view(ready),
            Some(View {
                summary: SUMMARY,
                remaining: MIN_FOCUSED_AGE,
                approve_enabled: true,
            })
        );
        assert_eq!(model.handle(Approve(KeyboardCtrlEnter), ready), Approved);
    }

    #[test]
    fn refocusing_restarts_the_delay() {
        let start = Instant::now();
        let ready = start + MIN_FOCUSED_AGE;
        let mut model = focused(start, ready + MIN_FOCUSED_AGE * 2);
        model.handle(FocusLost, ready);
        model.handle(FocusGained, ready);
        assert_eq!(model.handle(Approve(KeyboardCtrlEnter), ready), Presented);
        assert_eq!(
            model.handle(Approve(ActivateApproveButton), ready + MIN_FOCUSED_AGE),
            Approved
        );
    }

    #[test]
    fn expiry_beats_even_an_enabled_gesture_at_the_boundary() {
        let start = Instant::now();
        let deadline = start + MIN_FOCUSED_AGE * 2;
        for event in [
            Approve(KeyboardCtrlEnter),
            Approve(ActivateApproveButton),
            Reject,
            Dismiss,
        ] {
            let mut model = focused(start, deadline);
            assert!(
                model
                    .view(deadline - Duration::from_nanos(1))
                    .unwrap()
                    .approve_enabled
            );
            assert_eq!(model.handle(event, deadline), Expired);
        }
        let mut model = ConfirmationModel::present(SUMMARY, deadline, deadline);
        assert_eq!(model.handle(Refresh, start), Expired);
    }

    #[test]
    fn keyboard_outcomes_are_distinct_and_all_terminals_absorb_events() {
        let start = Instant::now();
        let ready = start + MIN_FOCUSED_AGE;
        let deadline = ready + MIN_FOCUSED_AGE;
        for (event, time, expected) in [
            (Approve(KeyboardCtrlEnter), ready, Approved),
            (KeyboardReject, start, Rejected),
            (KeyboardEscape, start, Dismissed),
            (Refresh, deadline, Expired),
        ] {
            let mut model = focused(start, deadline);
            assert_eq!(model.handle(event, time), expected);
            for next in [
                Approve(ActivateApproveButton),
                Reject,
                Dismiss,
                FocusLost,
                FocusGained,
                Refresh,
            ] {
                assert_eq!(model.handle(next, ready), expected);
            }
            assert_eq!(model.view(deadline), None);
            assert_eq!(model.handle(Refresh, deadline), expected);
        }
    }

    #[test]
    fn stale_focus_event_cannot_backdate_the_gate() {
        let stale = Instant::now();
        let now = stale + MIN_FOCUSED_AGE;
        let mut model = ConfirmationModel::present(SUMMARY, now, now + MIN_FOCUSED_AGE);
        assert_eq!(model.handle(FocusGained, stale), Dismissed);
    }
}
