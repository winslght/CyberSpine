//! Portable, single-session presentation state. See docs/ui-shell.md.
pub mod episode;
pub mod timeline;

use crate::confirmation::ActionKind;
use crate::confirmation::review::{ReviewModel, ReviewState, ReviewView};
use crate::settings_confirmation::{
    ConfirmationAudit, ConfirmationHandler, DenyReason, SettingsIntent, SettingsReview,
};
use cyberspine_core::review::{Identity, WorkspaceReview};
use cyberspine_core::{Availability, TimestampMs};
use episode::LatestEpisode;
use std::collections::{BTreeMap, BTreeSet};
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
    pub const UNKNOWN: Self = Self {
        sensing: Availability::TemporarilyUnavailable,
        audit: Availability::TemporarilyUnavailable,
    };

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

/// A stable wake-gate code and a pre-reviewed, payload-free display line.
pub struct WakeExplanationInput<'a> {
    pub reason_code: &'a str,
    pub line: &'a str,
}

const WAKE_LINE_MAX_BYTES: usize = 120;
const WAKE_FALLBACK: &str = "Wake decision reason unavailable.";

impl WakeExplanationInput<'_> {
    fn project(self) -> Option<(&'static str, String)> {
        // Keep the portable shell independent of the producer's types.
        const KNOWN_CODES: &[&str] = &[
            "idle_state_unavailable",
            "urgent_request",
            "scheduled_request",
            "no_wake_requested",
            "away_deferred",
            "idle_rate_limited",
            "idle_foreground_deferred",
            "foreground_changed",
            "active_with_deferred_requests",
            "idle_interval_ready",
        ];
        let code = KNOWN_CODES
            .iter()
            .copied()
            .find(|&code| code == self.reason_code)?;
        let line = self.line.trim();
        let line = line[..line.floor_char_boundary(WAKE_LINE_MAX_BYTES)].trim_end();
        if line.is_empty()
            || line.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        Some((code, line.to_owned()))
    }
}

fn pending_escalations_line(count: usize) -> &'static str {
    match count {
        0 => "Pending escalations · 0",
        1 => "Pending escalations · 1",
        2..=5 => "Pending escalations · 2–5",
        _ => "Pending escalations · 6+",
    }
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

/// One confirmed dismissal, bound to the displayed review and caller time.
pub struct DismissalSubmission {
    identity: Identity,
    action: ActionKind,
    timestamp_ms: TimestampMs,
}

impl DismissalSubmission {
    pub fn proposal_id(&self) -> u128 {
        self.identity.proposal_id
    }

    pub fn action(&self) -> ActionKind {
        self.action
    }

    pub fn timestamp_ms(&self) -> TimestampMs {
        self.timestamp_ms
    }

    /// Dispatch once on the host's worker and carry the matching result back.
    pub fn send(self, send: impl FnOnce(&Self) -> DismissalStatus) -> DismissalCompletion {
        let status = send(&self);
        DismissalCompletion {
            identity: self.identity,
            status,
        }
    }
}

pub struct DismissalCompletion {
    identity: Identity,
    status: DismissalStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DismissalStatus {
    Acknowledged,
    Denied,
    Unavailable,
    NotDelivered,
}

impl DismissalStatus {
    pub fn label_zh_cn(self) -> &'static str {
        match self {
            Self::Acknowledged => "已忽略，短时间内不会再提醒",
            Self::Denied => "忽略请求被拒绝",
            Self::Unavailable => "忽略未生效，后台程序暂无法处理",
            Self::NotDelivered => "未确认送达，未收到有效回复",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Status,
    Control(Identity, Decision),
    Timeline,
    Health,
}

impl Focus {
    fn review(self) -> Option<Identity> {
        match self {
            Self::Control(id, _) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    CtrlEnter,
    Enter,
    Space,
    Escape,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ShellView<'a> {
    pub sequence: u64,
    pub resident: Resident,
    pub health: Health,
    pub wake_reason_code: Option<&'static str>,
    pub wake_line: &'a str,
    pub pending_escalations_line: &'static str,
    pub latest_episode: LatestEpisode,
    pub cards: Vec<ReviewView>,
    pub dismissal_status: Option<DismissalStatus>,
    pub dismissal_in_flight: bool,
    pub timeline: &'a [TimelineEntry],
    pub focused: Focus,
    pub focus_order: Vec<Focus>,
    pub reduced_motion: bool,
}

struct Card {
    review: WorkspaceReview,
    state: CardState,
    displayed: bool,
}

enum CardState {
    Reviewing(ReviewModel),
    Retired,
}

impl Card {
    fn pending(&mut self, now: Instant, focused: Option<Identity>) -> Option<ReviewView> {
        let CardState::Reviewing(model) = &mut self.state else {
            return None;
        };
        let view = model.project(self.review, now, focused == Some(self.review.identity));
        if matches!(
            view,
            Some(ReviewView {
                state: ReviewState::Pending(_),
                ..
            })
        ) {
            view
        } else {
            self.state = CardState::Retired;
            None
        }
    }
}

#[derive(Default)]
pub struct Shell {
    status: Option<(u64, Resident, Health)>,
    wake_explanation: Option<(&'static str, String)>,
    pending_escalations_line: Option<&'static str>,
    latest_episode: LatestEpisode,
    cards: BTreeMap<u128, Card>,
    dismissed: BTreeSet<u128>,
    dismissal_in_flight: Option<Identity>,
    dismissal_status: Option<DismissalStatus>,
    focused: Focus,
    timeline: Vec<TimelineEntry>,
    reduced_motion: bool,
}

impl Shell {
    /// Remove the displayed reviews when their source becomes unavailable.
    pub fn clear_reviews(&mut self) {
        self.cards.clear();
        if self.focused.review().is_some() {
            self.focused = Focus::Status;
        }
    }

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

    /// Apply a snapshot with unavailable wake and escalation information.
    pub fn apply(&mut self, snapshot: Snapshot<'_>, now: Instant) -> bool {
        self.apply_with_status(snapshot, None, None, now)
    }

    /// Replace the snapshot and its status details together. A missing count
    /// means unavailable. Stale and duplicate snapshots leave the view intact.
    pub fn apply_with_status(
        &mut self,
        snapshot: Snapshot<'_>,
        wake_explanation: Option<WakeExplanationInput<'_>>,
        pending_escalations: Option<usize>,
        now: Instant,
    ) -> bool {
        self.apply_with_episode(
            snapshot,
            wake_explanation,
            pending_escalations,
            LatestEpisode::NoData,
            now,
        )
    }

    /// Replace the current episode along with the rest of the snapshot.
    pub fn apply_with_episode(
        &mut self,
        snapshot: Snapshot<'_>,
        wake_explanation: Option<WakeExplanationInput<'_>>,
        pending_escalations: Option<usize>,
        latest_episode: LatestEpisode,
        now: Instant,
    ) -> bool {
        if self
            .status
            .is_some_and(|(seq, ..)| seq >= snapshot.sequence)
        {
            return false;
        }
        self.status = Some((snapshot.sequence, snapshot.resident, snapshot.health));
        self.wake_explanation = wake_explanation.and_then(WakeExplanationInput::project);
        self.pending_escalations_line = pending_escalations.map(pending_escalations_line);
        self.latest_episode = latest_episode;
        self.reduced_motion = snapshot.reduced_motion;
        self.timeline = recent_audit(snapshot.audit);
        let mut next = BTreeMap::new();
        for &review in snapshot.reviews {
            let id = review.identity.proposal_id;
            if self.dismissed.contains(&id) {
                continue;
            }
            let mut card = self.cards.remove(&id).unwrap_or_else(|| Card {
                review,
                state: CardState::Reviewing(ReviewModel::default()),
                displayed: false,
            });
            if snapshot.resident == Resident::Locked {
                card.displayed = false;
            }
            card.review = review;
            // Ambiguous IDs cannot receive a gesture.
            if next.contains_key(&id) {
                card.state = CardState::Retired;
            }
            next.insert(id, card);
        }
        self.cards = next;
        self.set_focus(self.focused, now);
        true
    }

    /// Card-level focus starts on Dismiss. Pass None on focus loss.
    pub fn focus(&mut self, requested: Option<Identity>, now: Instant) {
        self.set_focus(
            requested.map_or(Focus::Status, |id| Focus::Control(id, Decision::Dismiss)),
            now,
        );
    }

    pub(crate) fn focused(&self) -> Focus {
        self.focused
    }

    /// Report the exact focused control. Unavailable controls fall back to Status.
    pub fn set_focus(&mut self, requested: Focus, now: Instant) {
        let locked = matches!(self.status, Some((_, Resident::Locked, _)));
        let requested_id = if locked { None } else { requested.review() };
        self.focused = if requested.review().is_some() {
            Focus::Status
        } else {
            requested
        };
        for card in self.cards.values_mut() {
            if let Some(view) = card.pending(now, requested_id)
                && requested_id == Some(view.identity)
            {
                if requested == Focus::Control(view.identity, Decision::Approve)
                    && matches!(view.state, ReviewState::Pending(v) if !v.approve_enabled)
                {
                    card.pending(now, None);
                } else {
                    self.focused = requested;
                }
            }
        }
    }

    /// Status starts focused. Enter and Space activate the focused Dismiss or
    /// Deny control. Keyboard approval requires Ctrl+Enter on a focused card
    /// after the approval delay. Escape dismisses the focused review.
    pub fn shortcut(&mut self, key: Shortcut, now: Instant) -> Option<DecisionIntent> {
        let Focus::Control(id, focused) = self.focused else {
            return None;
        };
        let decision = match key {
            Shortcut::CtrlEnter => Decision::Approve,
            Shortcut::Escape => Decision::Dismiss,
            Shortcut::Enter | Shortcut::Space if focused != Decision::Approve => focused,
            Shortcut::Enter | Shortcut::Space => return None,
        };
        self.decide(id, decision, now)
    }

    /// A review window close dismisses its exact review even after focus loss.
    pub fn close_review(&mut self, identity: Identity, now: Instant) -> Option<DecisionIntent> {
        self.finish_review(identity, Decision::Dismiss, now)
    }

    /// Dispatch an explicit button action on the focused card.
    pub fn decide(
        &mut self,
        identity: Identity,
        decision: Decision,
        now: Instant,
    ) -> Option<DecisionIntent> {
        if self.focused.review() != Some(identity) {
            return None;
        }
        self.finish_review(identity, decision, now)
    }

    fn finish_review(
        &mut self,
        identity: Identity,
        decision: Decision,
        now: Instant,
    ) -> Option<DecisionIntent> {
        if matches!(self.status, Some((_, Resident::Locked, _)))
            || self.dismissal_in_flight == Some(identity)
        {
            return None;
        }
        let card = self.cards.get_mut(&identity.proposal_id)?;
        if card.review.identity != identity {
            return None;
        }
        let ReviewState::Pending(view) = card.pending(now, self.focused.review())?.state else {
            return None;
        };
        if decision == Decision::Approve && !view.approve_enabled {
            return None;
        }
        if decision != Decision::Dismiss {
            card.state = CardState::Retired;
            if self.focused.review() == Some(identity) {
                self.focused = Focus::Status;
            }
        }
        Some(DecisionIntent { identity, decision })
    }

    /// Recheck the exact review just before dispatch. The host owns the transport.
    pub fn begin_dismissal(
        &mut self,
        intent: DecisionIntent,
        timestamp_ms: TimestampMs,
        now: Instant,
    ) -> Option<DismissalSubmission> {
        if intent.decision != Decision::Dismiss
            || self.dismissal_in_flight.is_some()
            || matches!(self.status, Some((_, Resident::Locked, _)))
        {
            return None;
        }
        let identity = intent.identity;
        let card = self.cards.get_mut(&identity.proposal_id)?;
        if !card.displayed || card.review.identity != identity {
            return None;
        }
        let ReviewState::Pending(view) = card.pending(now, self.focused.review())?.state else {
            return None;
        };
        self.dismissal_in_flight = Some(identity);
        self.dismissal_status = None;
        Some(DismissalSubmission {
            identity,
            action: view.summary.action,
            timestamp_ms,
        })
    }

    pub fn finish_dismissal(&mut self, completion: DismissalCompletion) {
        let DismissalCompletion { identity, status } = completion;
        if self.dismissal_in_flight != Some(identity) {
            return;
        }
        self.dismissal_in_flight = None;
        self.dismissal_status = Some(status);
        if status == DismissalStatus::Acknowledged {
            // Keep an acknowledgment even if the review disappeared during the call.
            self.dismissed.insert(identity.proposal_id);
            if self
                .cards
                .get(&identity.proposal_id)
                .is_some_and(|card| card.review.identity == identity)
            {
                self.cards.remove(&identity.proposal_id);
            }
            if self.focused.review() == Some(identity) {
                self.focused = Focus::Status;
            }
        }
    }

    /// No status is inferred before the first snapshot.
    pub fn view(&mut self, now: Instant) -> Option<ShellView<'_>> {
        let (sequence, resident, health) = self.status?;
        let mut cards = Vec::new();
        let mut focus_order = vec![Focus::Status];
        if resident != Resident::Locked {
            for card in self.cards.values_mut() {
                if let Some(view) = card.pending(now, self.focused.review()) {
                    card.displayed = true;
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
        if !focus_order.contains(&self.focused) {
            self.focused = Focus::Status;
        }
        Some(ShellView {
            sequence,
            resident,
            health,
            wake_reason_code: self.wake_explanation.as_ref().map(|(code, _)| *code),
            wake_line: self
                .wake_explanation
                .as_ref()
                .map_or(WAKE_FALLBACK, |(_, line)| line.as_str()),
            pending_escalations_line: self
                .pending_escalations_line
                .unwrap_or("Pending escalations · unknown"),
            latest_episode: self.latest_episode,
            cards,
            dismissal_status: self.dismissal_status,
            dismissal_in_flight: self.dismissal_in_flight.is_some(),
            timeline: &self.timeline,
            focused: self.focused,
            focus_order,
            reduced_motion: self.reduced_motion,
        })
    }
}

#[cfg(test)]
mod tests;
