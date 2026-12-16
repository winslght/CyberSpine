//! One read-only presentation per proposal. Only the pending variant has controls.
use super::{ActionKind, ConfirmationModel, Event, State, Summary, TargetClass, View};
use cyberspine_core::RiskLevel;
use cyberspine_core::review::{Identity, Outcome, Requester, Status, WorkspaceReview};
use std::time::Instant;

#[derive(Debug, PartialEq, Eq)]
pub struct ReviewView {
    pub identity: Identity,
    pub state: ReviewState,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewState {
    Pending(View),
    Closed(Outcome),
}

impl ReviewView {
    pub fn requester(&self) -> &'static str {
        match self.identity.requested_by {
            Requester::LocalMind => "local_mind",
            Requester::McpClient => "mcp",
            Requester::TopBrain => "top_brain",
            Requester::PluginReflex => "plugin_reflex",
        }
    }

    /// Only the local user can decide, regardless of who proposed the action.
    pub fn reviewer(&self) -> &'static str {
        "ui"
    }
}

#[derive(Default)]
pub struct ReviewModel {
    identity: Option<Identity>,
    card: Option<ConfirmationModel>,
    closed: Option<Outcome>,
}

impl ReviewModel {
    /// Supply a fresh agent snapshot on each render and focus change.
    /// Retire this model on read failure or identity mismatch.
    pub fn project(
        &mut self,
        review: WorkspaceReview,
        now: Instant,
        focused: bool,
    ) -> Option<ReviewView> {
        let identity = review.identity;
        if *self.identity.get_or_insert(identity) != identity {
            self.closed.get_or_insert(Outcome::Dismissed);
            return None;
        }

        // Approval closes review, but the grant may subsequently be spent or expire.
        let state = match (self.closed, review.status) {
            (
                Some(Outcome::Approved),
                Status::Closed(next @ (Outcome::Consumed | Outcome::Expired)),
            ) => ReviewState::Closed(next),
            (Some(previous), _) => ReviewState::Closed(previous),
            (None, Status::Closed(outcome)) => ReviewState::Closed(outcome),
            (None, Status::Pending { remaining }) => self.pending(remaining, now, focused)?,
        };
        if let ReviewState::Closed(outcome) = state {
            self.closed = Some(outcome);
            self.card = None;
        }
        Some(ReviewView { identity, state })
    }

    fn pending(
        &mut self,
        remaining: std::time::Duration,
        now: Instant,
        focused: bool,
    ) -> Option<ReviewState> {
        let deadline = now.checked_add(remaining).unwrap_or(now);
        let card = self.card.get_or_insert_with(|| {
            ConfirmationModel::present(
                Summary {
                    action: ActionKind::OpenWorkspace,
                    target: TargetClass::RegisteredWorkspace,
                    risk: RiskLevel::Low,
                },
                now,
                deadline,
            )
        });
        // A delayed or repeated snapshot cannot extend the original lifetime.
        card.deadline = card.deadline.min(deadline);
        let event = if focused {
            Event::FocusGained
        } else {
            Event::FocusLost
        };
        let state = match card.handle(event, now) {
            State::Presented => ReviewState::Pending(card.view(now)?),
            State::Expired => ReviewState::Closed(Outcome::Expired),
            _ => ReviewState::Closed(Outcome::Dismissed),
        };
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const PENDING: WorkspaceReview = WorkspaceReview {
        identity: Identity {
            proposal_id: 1,
            proposal_hash: [9; 32],
            requested_by: Requester::McpClient,
        },
        status: Status::Pending {
            remaining: Duration::from_secs(3),
        },
    };

    #[test]
    fn pending_shows_requester_separately_and_never_restarts_the_countdown() {
        let start = Instant::now();
        for (requested_by, label) in [
            (Requester::McpClient, "mcp"),
            (Requester::TopBrain, "top_brain"),
            (Requester::LocalMind, "local_mind"),
        ] {
            let mut review = PENDING;
            review.identity.requested_by = requested_by;
            let mut model = ReviewModel::default();
            for seconds in [0, 1, 3, 4] {
                let view = model
                    .project(review, start + Duration::from_secs(seconds), true)
                    .unwrap();
                assert_eq!(view.identity, review.identity);
                assert_eq!(view.reviewer(), "ui");
                assert_eq!(view.requester(), label);
                if seconds >= 3 {
                    assert_eq!(view.state, ReviewState::Closed(Outcome::Expired));
                } else {
                    let ReviewState::Pending(card) = view.state else {
                        panic!()
                    };
                    assert_eq!(card.remaining, Duration::from_secs(3 - seconds));
                    assert_eq!(card.approve_enabled, seconds >= 1);
                    assert_eq!(card.summary.risk, RiskLevel::Low);
                }
            }
        }
    }

    #[test]
    fn terminal_snapshots_remove_controls_and_ignore_stale_pending() {
        let now = Instant::now();
        for outcome in [
            Outcome::Approved,
            Outcome::Rejected,
            Outcome::Dismissed,
            Outcome::Expired,
            Outcome::Consumed,
        ] {
            let closed = WorkspaceReview {
                status: Status::Closed(outcome),
                ..PENDING
            };
            for initial in [PENDING, closed] {
                let mut model = ReviewModel::default();
                model.project(initial, now, true);
                for snapshot in [closed, PENDING] {
                    let view = model.project(snapshot, now, true).unwrap();
                    assert_eq!(view.state, ReviewState::Closed(outcome));
                }
            }
        }
    }

    #[test]
    fn same_id_with_a_different_hash_cannot_inherit_focus() {
        let now = Instant::now();
        let mut model = ReviewModel::default();
        model.project(PENDING, now, true);
        let mut changed = PENDING;
        changed.identity.proposal_hash[31] ^= 1;
        let later = now + Duration::from_secs(1);
        assert_eq!(model.project(changed, later, true), None);
        assert_eq!(
            model.project(PENDING, later, true).unwrap().state,
            ReviewState::Closed(Outcome::Dismissed)
        );
    }
}
