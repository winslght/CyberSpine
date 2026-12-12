//! Portable, single-session presentation state. See docs/ui-shell.md.
pub mod timeline;

use crate::confirmation::review::{ReviewModel, ReviewState, ReviewView};
use crate::settings_confirmation::{
    ConfirmationAudit, ConfirmationHandler, DenyReason, SettingsIntent, SettingsReview,
};
use cyberspine_core::review::{Identity, WorkspaceReview};
use cyberspine_core::{Availability, TimestampMs};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resident {
    Running,
    Paused,
    Locked,
    Quiet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    pub sensing: Availability,
    pub audit: Availability,
}

impl Health {
    pub fn degraded(self) -> bool {
        self.sensing != Availability::Observed || self.audit != Availability::Observed
    }
}

/// Only the action label is accepted for classification. Never pass subject or detail.
pub struct AuditInput<'a> {
    pub id: i64,
    pub at_ms: TimestampMs,
    pub action: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditKind {
    ContextRead,
    DisclosureBlocked,
    WorkspaceReview,
    RetentionSweep,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineEntry {
    pub id: i64,
    pub at_ms: TimestampMs,
    pub kind: AuditKind,
}

pub const TIMELINE_CAP: usize = 32;

fn recent_audit(rows: &[AuditInput<'_>]) -> Vec<TimelineEntry> {
    let mut recent = BTreeMap::new();
    for row in rows {
        let kind = match row.action {
            "context_read" => AuditKind::ContextRead,
            "disclosure_blocked" => AuditKind::DisclosureBlocked,
            "workspace_approval_v1" => AuditKind::WorkspaceReview,
            "retention_sweep" => AuditKind::RetentionSweep,
            _ => AuditKind::Other,
        };
        recent.insert(
            row.id,
            TimelineEntry {
                id: row.id,
                at_ms: row.at_ms,
                kind,
            },
        );
        if recent.len() > TIMELINE_CAP {
            recent.pop_first();
        }
    }
    recent.into_values().rev().collect()
}

/// Full replacement. Review durations must be relative to the supplied apply time.
pub struct Snapshot<'a> {
    pub sequence: u64,
    pub resident: Resident,
    pub health: Health,
    pub reviews: &'a [WorkspaceReview],
    pub audit: &'a [AuditInput<'a>],
    pub reduced_motion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Deny,
    Dismiss,
}

/// Local gesture only. No grant, challenge, action parameters or execution path.
#[derive(Debug, PartialEq, Eq)]
pub struct DecisionIntent {
    pub identity: Identity,
    pub decision: Decision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Status,
    Control(Identity, Decision),
    Timeline,
    Health,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    CtrlEnter,
    ActivateFocusedDeny,
    Escape,
}

pub const SHORTCUTS: [(Shortcut, Decision); 3] = [
    (Shortcut::CtrlEnter, Decision::Approve),
    (Shortcut::ActivateFocusedDeny, Decision::Deny),
    (Shortcut::Escape, Decision::Dismiss),
];

#[derive(Debug, PartialEq, Eq)]
pub struct ShellView<'a> {
    pub sequence: u64,
    pub resident: Resident,
    pub health: Health,
    pub cards: Vec<ReviewView>,
    pub timeline: &'a [TimelineEntry],
    pub focus_order: Vec<Focus>,
    pub reduced_motion: bool,
}

struct Card {
    review: WorkspaceReview,
    model: ReviewModel,
    retired: bool,
}

impl Card {
    fn pending(&mut self, now: Instant, focused: Option<Identity>) -> Option<ReviewView> {
        if self.retired {
            return None;
        }
        let view = self
            .model
            .project(self.review, now, focused == Some(self.review.identity));
        if matches!(
            view,
            Some(ReviewView {
                state: ReviewState::Pending(_),
                ..
            })
        ) {
            view
        } else {
            self.retired = true;
            None
        }
    }
}

#[derive(Default)]
pub struct Shell {
    status: Option<(u64, Resident, Health)>,
    cards: BTreeMap<u128, Card>,
    focused: Option<Identity>,
    timeline: Vec<TimelineEntry>,
    reduced_motion: bool,
}

impl Shell {
    /// The review is the single-use presentation token. Sample the same
    /// trusted clock before display and on return, even for enabled controls.
    ///
    /// ```compile_fail
    /// use cyberspine_ui::{shell::Shell, settings_confirmation::{ConfirmationHandler, SettingsReview}};
    /// fn twice(shell: &Shell, handler: &mut dyn ConfirmationHandler, review: SettingsReview) {
    ///     let _ = shell.present_settings(review, handler, 100, || 0);
    ///     let _ = shell.present_settings(review, handler, 100, || 0);
    /// }
    /// ```
    pub fn present_settings(
        &self,
        review: SettingsReview,
        handler: &mut dyn ConfirmationHandler,
        deadline_ms: TimestampMs,
        mut now: impl FnMut() -> TimestampMs,
    ) -> SettingsIntent {
        use ConfirmationAudit::Deny;
        let start = now();
        let blocked = match self.status {
            None => Some(DenyReason::Unavailable),
            Some((_, Resident::Locked, _)) => Some(DenyReason::Locked),
            _ if start >= deadline_ms => Some(DenyReason::Timeout),
            _ => None,
        };
        if let Some(reason) = blocked {
            return review.finish(Deny(reason), start);
        }
        let event = handler.present(review.text(), deadline_ms);
        let end = now();
        let outcome = if end < start {
            Deny(DenyReason::ClockRollback)
        } else if end >= deadline_ms {
            Deny(DenyReason::Timeout)
        } else {
            event.into()
        };
        review.finish(outcome, end)
    }

    /// Ignore stale and duplicate snapshots before touching any presentation state.
    pub fn apply(&mut self, snapshot: Snapshot<'_>, now: Instant) -> bool {
        if self
            .status
            .is_some_and(|(seq, ..)| seq >= snapshot.sequence)
        {
            return false;
        }
        self.status = Some((snapshot.sequence, snapshot.resident, snapshot.health));
        self.reduced_motion = snapshot.reduced_motion;
        self.timeline = recent_audit(snapshot.audit);
        let mut next = BTreeMap::new();
        for &review in snapshot.reviews {
            let id = review.identity.proposal_id;
            let mut card = self.cards.remove(&id).unwrap_or_else(|| Card {
                review,
                model: ReviewModel::default(),
                retired: false,
            });
            card.review = review;
            // Ambiguous IDs cannot receive a gesture.
            if next.contains_key(&id) {
                card.retired = true;
            }
            next.insert(id, card);
        }
        self.cards = next;
        self.focus(self.focused, now);
        true
    }

    /// None on focus loss. Lock clears focus and hides all decision controls.
    pub fn focus(&mut self, requested: Option<Identity>, now: Instant) {
        let locked = matches!(self.status, Some((_, Resident::Locked, _)));
        let requested = if locked { None } else { requested };
        self.focused = None;
        for card in self.cards.values_mut() {
            if card.pending(now, requested).is_some() && requested == Some(card.review.identity) {
                self.focused = requested;
            }
        }
    }

    /// Dispatch against the exact focused card and recheck its deadline and focus age.
    pub fn decide(
        &mut self,
        identity: Identity,
        decision: Decision,
        now: Instant,
    ) -> Option<DecisionIntent> {
        if self.focused != Some(identity) {
            return None;
        }
        let card = self.cards.get_mut(&identity.proposal_id)?;
        let ReviewState::Pending(view) = card.pending(now, self.focused)?.state else {
            return None;
        };
        if decision == Decision::Approve && !view.approve_enabled {
            return None;
        }
        card.retired = true;
        self.focused = None;
        Some(DecisionIntent { identity, decision })
    }

    /// No status is inferred before the first snapshot.
    pub fn view(&mut self, now: Instant) -> Option<ShellView<'_>> {
        let (sequence, resident, health) = self.status?;
        let mut cards = Vec::new();
        let mut focus_order = vec![Focus::Status];
        if resident != Resident::Locked {
            for card in self.cards.values_mut() {
                if let Some(view) = card.pending(now, self.focused) {
                    let id = view.identity;
                    focus_order.push(Focus::Control(id, Decision::Dismiss));
                    focus_order.push(Focus::Control(id, Decision::Deny));
                    if matches!(&view.state, ReviewState::Pending(v) if v.approve_enabled) {
                        focus_order.push(Focus::Control(id, Decision::Approve));
                    }
                    cards.push(view);
                }
            }
        }
        focus_order.extend([Focus::Timeline, Focus::Health]);
        Some(ShellView {
            sequence,
            resident,
            health,
            cards,
            timeline: &self.timeline,
            focus_order,
            reduced_motion: self.reduced_motion,
        })
    }
}

#[cfg(test)]
mod tests;
