//! Keyboard preview. The standalone host starts without a resident snapshot.
use crate::confirmation::card::{CardInput, CardStatus, ConfirmationCard};
use crate::confirmation::review::ReviewState;
use crate::confirmation::{ActionKind, TargetClass};
use crate::shell::episode::LatestEpisode;
use crate::shell::{AuditKind, Decision, Focus, Resident, Shell, Shortcut};
use cyberspine_core::Availability;
use std::time::Instant;

const DISCONNECTED_FOCUS_ORDER: [Focus; 3] = [Focus::Status, Focus::Timeline, Focus::Health];

fn availability(value: Availability) -> &'static str {
    match value {
        Availability::Observed => "observed",
        Availability::TemporarilyUnavailable => "temporarily unavailable",
        Availability::Unavailable => "unavailable",
    }
}

fn category(kind: AuditKind) -> &'static str {
    match kind {
        AuditKind::ContextRead => "Context read",
        AuditKind::DisclosureBlocked => "Disclosure blocked",
        AuditKind::WorkspaceReview => "Workspace review",
        AuditKind::RetentionSweep => "Retention sweep",
        AuditKind::Other => "Other",
    }
}

fn label(decision: Decision) -> &'static str {
    match decision {
        Decision::Dismiss => "Dismiss",
        Decision::Deny => "Deny",
        Decision::Approve => "Approve",
    }
}

fn focus_marker(focused: Focus, row: Focus) -> &'static str {
    if focused == row { "▶ " } else { "" }
}

pub struct Preview {
    shell: Shell,
    last: Option<Decision>,
}

pub struct Frame {
    pub rows: Vec<String>,
    pub ticking: bool,
}

impl Preview {
    pub fn new(_now: Instant) -> Self {
        Self {
            shell: Shell::default(),
            last: None,
        }
    }

    pub fn blur(&mut self, now: Instant) {
        self.shell.set_focus(Focus::Status, now);
    }

    /// The adapter excludes held keys, character input and unrelated modifiers.
    pub fn key(&mut self, key: &str, ctrl: bool, shift: bool, now: Instant) -> bool {
        let shortcut = match (key, ctrl, shift) {
            ("tab", false, _) => {
                let disconnected_focus = self.shell.focused();
                let view = self.shell.view(now);
                let (focused, order) = match &view {
                    Some(view) => (view.focused, view.focus_order.as_slice()),
                    None => (disconnected_focus, DISCONNECTED_FOCUS_ORDER.as_slice()),
                };
                let index = order.iter().position(|f| *f == focused).unwrap_or(0);
                let delta = if shift { order.len() - 1 } else { 1 };
                self.shell
                    .set_focus(order[(index + delta) % order.len()], now);
                return true;
            }
            ("enter", true, false) => Shortcut::CtrlEnter,
            ("escape", false, false) => Shortcut::Escape,
            ("enter", false, false) => Shortcut::Enter,
            ("space", false, false) => Shortcut::Space,
            _ => return false,
        };
        let Some(intent) = self.shell.shortcut(shortcut, now) else {
            return false;
        };
        self.last = Some(intent.decision);
        true
    }

    pub fn frame(&mut self, now: Instant) -> Frame {
        let disconnected_focus = self.shell.focused();
        let Some(view) = self.shell.view(now) else {
            let marker = |focus| focus_marker(disconnected_focus, focus);
            return Frame {
                rows: [
                    format!("{}Not connected", marker(Focus::Status)),
                    CardStatus::Unavailable.label().into(),
                    format!(
                        "{}Audit history   /   History unavailable",
                        marker(Focus::Timeline)
                    ),
                    format!(
                        "{}Sensing unavailable   ·   Audit unavailable",
                        marker(Focus::Health)
                    ),
                ]
                .into_iter()
                .chain(LatestEpisode::NotConnected.lines())
                .collect(),
                ticking: false,
            };
        };
        let marker = |focus| focus_marker(view.focused, focus);
        let mut rows = vec![format!(
            "{}{:?}   ·   Reduced motion {}",
            marker(Focus::Status),
            view.resident,
            if view.reduced_motion { "on" } else { "off" }
        )];
        if view.resident == Resident::Locked {
            rows.push("Reviews hidden while locked".into());
        } else if view.cards.is_empty() {
            rows.push(CardStatus::NoPending.label().into());
        }
        let mut ticking = false;
        for review in &view.cards {
            let ReviewState::Pending(pending) = &review.state else {
                let card = ConfirmationCard::project(CardInput::Review {
                    review,
                    workspace_display_name: None,
                });
                rows.push(card.status.label_zh_cn().into());
                continue;
            };
            ticking = true;
            rows.push(format!(
                "{}   ·   {:?} risk   ·   {}   ·   {}s",
                match (pending.summary.action, pending.summary.target) {
                    (ActionKind::OpenWorkspace, TargetClass::RegisteredWorkspace) =>
                        "Open registered workspace",
                },
                pending.summary.risk,
                review.requester(),
                pending.remaining.as_secs_f64().ceil()
            ));
            let controls = view
                .focus_order
                .iter()
                .filter_map(|&focus| match focus {
                    Focus::Control(id, decision) if id == review.identity => {
                        Some(format!("{}{}", marker(focus), label(decision)))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            rows.push(controls.join("      "));
        }
        let history = if view.timeline.is_empty() {
            "History unavailable".to_owned()
        } else {
            view.timeline
                .iter()
                .map(|entry| category(entry.kind))
                .collect::<Vec<_>>()
                .join("  ·  ")
        };
        rows.push(format!(
            "{}Audit history   /   {history}",
            marker(Focus::Timeline)
        ));
        rows.push(format!(
            "{}Sensing {}   ·   Audit {}",
            marker(Focus::Health),
            availability(view.health.sensing),
            availability(view.health.audit)
        ));
        if let Some(decision) = self.last {
            rows.push(format!(
                "Last local intent   /   {}   ·   Nothing sent",
                label(decision)
            ));
        }
        rows.extend(view.latest_episode.lines());
        Frame { rows, ticking }
    }
}

#[cfg(test)]
mod tests;
