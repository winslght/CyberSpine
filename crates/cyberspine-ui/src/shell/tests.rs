use super::*;
use crate::confirmation::MIN_FOCUSED_AGE;
use cyberspine_core::review::{Outcome, Requester, Status};
use std::time::Duration;

fn pending(id: u128) -> WorkspaceReview {
    WorkspaceReview {
        identity: Identity {
            proposal_id: id,
            proposal_hash: [7; 32],
            requested_by: Requester::LocalMind,
        },
        status: Status::Pending {
            remaining: Duration::from_secs(5),
        },
    }
}

fn snapshot(sequence: u64, reviews: &[WorkspaceReview]) -> Snapshot<'_> {
    Snapshot {
        sequence,
        resident: Resident::Running,
        health: Health {
            sensing: Availability::Observed,
            audit: Availability::Observed,
        },
        reviews,
        audit: &[],
        reduced_motion: false,
    }
}

#[test]
fn snapshots_replace_state_but_stale_and_duplicate_are_inert() {
    let now = Instant::now();
    let mut shell = Shell::default();
    assert!(shell.view(now).is_none());
    let reviews = [pending(1)];
    let mut first = snapshot(3, &reviews);
    first.resident = Resident::Quiet;
    first.health.sensing = Availability::TemporarilyUnavailable;
    first.reduced_motion = true;
    assert!(shell.apply(first, now));
    shell.focus(Some(reviews[0].identity), now);
    for seq in [2, 3] {
        assert!(!shell.apply(snapshot(seq, &[]), now + Duration::from_secs(10)));
    }
    let view = shell.view(now).unwrap();
    assert_eq!(view.sequence, 3);
    assert_eq!(view.resident, Resident::Quiet);
    assert!(view.health.degraded());
    assert!(view.reduced_motion);
    assert_eq!(view.cards.len(), 1);
    assert!(
        shell
            .decide(
                reviews[0].identity,
                Decision::Approve,
                now + MIN_FOCUSED_AGE
            )
            .is_some()
    );
    let mut next = snapshot(4, &[]);
    next.resident = Resident::Paused;
    assert!(shell.apply(next, now + MIN_FOCUSED_AGE));
    let view = shell.view(now + MIN_FOCUSED_AGE).unwrap();
    assert_eq!(view.resident, Resident::Paused);
    assert!(!view.health.degraded());
    assert!(!view.reduced_motion);
    assert!(view.cards.is_empty());
}

#[test]
fn audit_evicts_lowest_ids_even_with_tied_or_reversed_times() {
    let now = Instant::now();
    let mut shell = Shell::default();
    let rows: Vec<_> = (0..TIMELINE_CAP as i64 + 3)
        .rev()
        .map(|id| AuditInput {
            id,
            at_ms: -id,
            action: "context_read",
        })
        .collect();
    shell.apply(
        Snapshot {
            audit: &rows,
            ..snapshot(0, &[])
        },
        now,
    );
    let view = shell.view(now).unwrap();
    assert_eq!(view.timeline.len(), TIMELINE_CAP);
    for (entry, input) in view.timeline.iter().zip(&rows) {
        assert_eq!(entry.id, input.id);
        assert_eq!(entry.kind, AuditKind::ContextRead);
    }
    shell.apply(snapshot(1, &[]), now);
    assert!(shell.view(now).unwrap().timeline.is_empty());
}

#[test]
fn unknown_audit_text_cannot_reach_the_view() {
    let now = Instant::now();
    let mut shell = Shell::default();
    {
        let secret = String::from("context_read PRIVATE_CANARY");
        let rows = [AuditInput {
            id: 9,
            at_ms: 1,
            action: &secret,
        }];
        shell.apply(
            Snapshot {
                audit: &rows,
                ..snapshot(1, &[pending(1)])
            },
            now,
        );
    }
    let view = shell.view(now).unwrap();
    assert_eq!(view.timeline[0].kind, AuditKind::Other);
    assert!(!format!("{view:?}").contains("PRIVATE_CANARY"));
}

#[test]
fn each_gesture_emits_only_one_intent_and_never_writes_audit() {
    let now = Instant::now();
    let reviews = [pending(42)];
    let id = reviews[0].identity;
    for decision in [Decision::Approve, Decision::Deny, Decision::Dismiss] {
        let mut shell = Shell::default();
        shell.apply(snapshot(1, &reviews), now);
        assert_eq!(shell.decide(id, decision, now), None);
        shell.focus(Some(id), now);
        let when = if decision == Decision::Approve {
            assert_eq!(shell.decide(id, decision, now), None);
            now + MIN_FOCUSED_AGE
        } else {
            now
        };
        assert_eq!(
            shell.decide(id, decision, when),
            Some(DecisionIntent {
                identity: id,
                decision
            })
        );
        shell.apply(snapshot(2, &reviews), when);
        shell.focus(Some(id), when);
        assert_eq!(shell.decide(id, decision, when), None);
        let view = shell.view(when).unwrap();
        assert!(view.cards.is_empty());
        assert!(view.timeline.is_empty());
    }
}

#[test]
fn focus_order_is_stable_and_lock_resets_approval_delay() {
    let start = Instant::now();
    let mut shell = Shell::default();
    let [a, b] = [pending(1), pending(2)];
    shell.apply(snapshot(1, &[b, a]), start);
    shell.focus(Some(a.identity), start);
    let now = start + MIN_FOCUSED_AGE;
    shell.apply(snapshot(2, &[a, b]), now);
    assert_eq!(
        shell.view(now).unwrap().focus_order,
        [
            Focus::Status,
            Focus::Control(a.identity, Decision::Dismiss),
            Focus::Control(a.identity, Decision::Deny),
            Focus::Control(a.identity, Decision::Approve),
            Focus::Control(b.identity, Decision::Dismiss),
            Focus::Control(b.identity, Decision::Deny),
            Focus::Timeline,
            Focus::Health,
        ]
    );
    shell.apply(
        Snapshot {
            resident: Resident::Locked,
            ..snapshot(3, &[a, b])
        },
        now,
    );
    shell.focus(Some(a.identity), now);
    assert!(shell.view(now).unwrap().cards.is_empty());
    assert_eq!(shell.decide(a.identity, Decision::Approve, now), None);
    shell.apply(snapshot(4, &[a, b]), now);
    shell.focus(Some(a.identity), now);
    assert_eq!(shell.decide(a.identity, Decision::Approve, now), None);
}

#[test]
fn repeated_snapshot_cannot_extend_deadline_and_dispatch_rechecks_time() {
    let start = Instant::now();
    let mut shell = Shell::default();
    let a = pending(1);
    shell.apply(snapshot(1, &[a]), start);
    shell.focus(Some(a.identity), start);
    shell.apply(snapshot(2, &[a]), start + MIN_FOCUSED_AGE);
    let deadline = start + Duration::from_secs(5);
    assert_eq!(shell.decide(a.identity, Decision::Approve, deadline), None);
    assert!(shell.view(deadline).unwrap().cards.is_empty());
}

#[test]
fn conflicting_and_closed_reviews_have_no_controls() {
    let now = Instant::now();
    let a = pending(1);
    let mut changed = a;
    changed.identity.proposal_hash[0] ^= 1;
    let closed = WorkspaceReview {
        status: Status::Closed(Outcome::Rejected),
        ..a
    };
    for reviews in [vec![a, a], vec![changed], vec![closed]] {
        let mut shell = Shell::default();
        shell.apply(snapshot(1, &[a]), now);
        shell.focus(Some(a.identity), now);
        assert_eq!(shell.decide(changed.identity, Decision::Deny, now), None);
        shell.apply(snapshot(2, &reviews), now);
        assert!(shell.view(now).unwrap().cards.is_empty());
        assert_eq!(shell.decide(a.identity, Decision::Deny, now), None);
    }
}

#[test]
fn shortcut_intents_follow_the_focused_card_without_transferring_focus_age() {
    let mut shell = Shell::default();
    let start = Instant::now();
    let [a, b] = [pending(1), pending(2)];
    shell.apply(snapshot(1, &[a, b]), start);
    shell.focus(Some(a.identity), start);
    let now = start + MIN_FOCUSED_AGE;
    shell.focus(Some(b.identity), now);
    let shortcut = |key| SHORTCUTS.iter().find(|(k, _)| *k == key).unwrap().1;
    let approve = shortcut(Shortcut::CtrlEnter);
    assert_eq!(approve, Decision::Approve);
    assert_eq!(shortcut(Shortcut::ActivateFocusedDeny), Decision::Deny);
    assert_eq!(shortcut(Shortcut::Escape), Decision::Dismiss);
    assert_eq!(shell.decide(a.identity, approve, now), None);
    assert_eq!(shell.decide(b.identity, approve, now), None);
    shell.focus(None, now);
    assert_eq!(shell.decide(b.identity, Decision::Deny, now), None);
}
