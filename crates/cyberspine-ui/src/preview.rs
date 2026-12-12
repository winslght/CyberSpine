//! Disconnected keyboard preview. Each fixture starts an independent shell session.
use crate::confirmation::review::ReviewState;
use crate::confirmation::{ActionKind, TargetClass};
use crate::shell::{
    AuditInput, AuditKind, Decision, Focus, Health, Resident, SHORTCUTS, Shell, Shortcut, Snapshot,
};
use cyberspine_core::Availability;
use cyberspine_core::review::{Identity, Requester, Status, WorkspaceReview};
use std::time::{Duration, Instant};

const SCENES: [Resident; 4] = [
    Resident::Running,
    Resident::Paused,
    Resident::Quiet,
    Resident::Locked,
];

fn fixture(scene: usize, now: Instant) -> Shell {
    use Availability::*;
    let resident = SCENES[scene];
    let (sensing, audit) = match resident {
        Resident::Running => (Observed, Observed),
        Resident::Paused => (Unavailable, TemporarilyUnavailable),
        Resident::Quiet => (TemporarilyUnavailable, Observed),
        Resident::Locked => (Unavailable, Unavailable),
    };
    let reviews =
        [(1, Requester::LocalMind), (2, Requester::TopBrain)].map(|(id, requested_by)| {
            WorkspaceReview {
                identity: Identity {
                    proposal_id: id,
                    requested_by,
                    proposal_hash: [0xab; 32],
                },
                status: Status::Pending {
                    remaining: Duration::from_secs(60 * id as u64),
                },
            }
        });
    let history = [
        AuditInput {
            id: 1,
            at_ms: 100,
            action: "context_read",
        },
        AuditInput {
            id: 2,
            at_ms: 200,
            action: "fixture_unknown",
        },
        AuditInput {
            id: 3,
            at_ms: 300,
            action: "disclosure_blocked",
        },
    ];
    let mut shell = Shell::default();
    shell.apply(
        Snapshot {
            sequence: 1,
            resident,
            health: Health { sensing, audit },
            reviews: &reviews,
            audit: if audit == Observed { &history } else { &[] },
            reduced_motion: resident != Resident::Running,
        },
        now,
    );
    shell
}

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

pub struct Preview {
    scene: usize,
    shell: Shell,
    cursor: Focus,
    last: Option<Decision>,
}

pub struct Frame {
    pub rows: Vec<String>,
    pub ticking: bool,
}

impl Preview {
    pub fn new(now: Instant) -> Self {
        Self {
            scene: 0,
            shell: fixture(0, now),
            cursor: Focus::Status,
            last: None,
        }
    }

    fn select(&mut self, target: Focus, now: Instant) {
        self.cursor = target;
        self.shell.focus(
            match target {
                Focus::Control(id, _) => Some(id),
                _ => None,
            },
            now,
        );
    }

    pub fn blur(&mut self, now: Instant) {
        self.select(Focus::Status, now);
    }

    fn order(&mut self, now: Instant) -> Vec<Focus> {
        let order = self.shell.view(now).expect("fixture loaded").focus_order;
        if !order.contains(&self.cursor) {
            self.blur(now);
        }
        order
    }

    /// The adapter excludes held keys, character input and unrelated modifiers.
    pub fn key(&mut self, key: &str, ctrl: bool, shift: bool, now: Instant) -> bool {
        let order = self.order(now);
        let shortcut = match (key, ctrl, shift) {
            ("f6", false, false) => {
                self.scene = (self.scene + 1) % SCENES.len();
                self.shell = fixture(self.scene, now);
                self.last = None;
                self.blur(now);
                return true;
            }
            ("tab", false, _) => {
                let index = order.iter().position(|f| *f == self.cursor).unwrap_or(0);
                let delta = if shift { order.len() - 1 } else { 1 };
                self.select(order[(index + delta) % order.len()], now);
                return true;
            }
            ("enter", true, false) => Shortcut::CtrlEnter,
            ("escape", false, false) => Shortcut::Escape,
            ("enter" | "space", false, false)
                if matches!(self.cursor, Focus::Control(_, Decision::Deny)) =>
            {
                Shortcut::ActivateFocusedDeny
            }
            _ => return false,
        };
        let Focus::Control(id, _) = self.cursor else {
            return false;
        };
        let Some((_, decision)) = SHORTCUTS.iter().find(|(key, _)| *key == shortcut) else {
            return false;
        };
        if let Some(intent) = self.shell.decide(id, *decision, now) {
            self.last = Some(intent.decision);
            self.blur(now);
        }
        true
    }

    pub fn frame(&mut self, now: Instant) -> Frame {
        self.order(now);
        let view = self.shell.view(now).expect("fixture loaded");
        let marker = |focus| if self.cursor == focus { "▶ " } else { "" };
        let mut rows = vec![format!(
            "{}{:?}   ·   Reduced motion {}",
            marker(Focus::Status),
            view.resident,
            if view.reduced_motion { "on" } else { "off" }
        )];
        if view.resident == Resident::Locked {
            rows.push("Reviews hidden while locked".into());
        } else if view.cards.is_empty() {
            rows.push("No pending fixture reviews".into());
        }
        for card in &view.cards {
            let ReviewState::Pending(pending) = &card.state else {
                continue;
            };
            rows.push(format!(
                "{}   ·   {:?} risk   ·   {}   ·   {}s",
                match (pending.summary.action, pending.summary.target) {
                    (ActionKind::OpenWorkspace, TargetClass::RegisteredWorkspace) =>
                        "Open registered workspace",
                },
                pending.summary.risk,
                card.requester(),
                pending.remaining.as_secs_f64().ceil()
            ));
            let controls = view
                .focus_order
                .iter()
                .filter_map(|&focus| match focus {
                    Focus::Control(id, decision) if id == card.identity => {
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
        Frame {
            rows,
            ticking: !view.cards.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests;
