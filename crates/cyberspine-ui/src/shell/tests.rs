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
    let wake = WakeExplanationInput {
        reason_code: "no_wake_requested",
        line: "Stayed quiet because no wake was due.",
    };
    assert!(shell.apply_with_status(first, Some(wake), Some(2), now));
    shell.focus(Some(reviews[0].identity), now);
    for seq in [2, 3] {
        assert!(!shell.apply(snapshot(seq, &[]), now + Duration::from_secs(10)));
    }
    let view = shell.view(now).unwrap();
    assert_eq!(view.sequence, 3);
    assert_eq!(view.resident, Resident::Quiet);
    assert!(view.health.degraded());
    assert!(view.reduced_motion);
    assert_eq!(view.wake_reason_code, Some("no_wake_requested"));
    assert_eq!(view.wake_line, "Stayed quiet because no wake was due.");
    assert_eq!(view.pending_escalations_line, "Pending escalations · 2–5");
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
    assert_eq!(view.wake_reason_code, None);
    assert_eq!(view.wake_line, "Wake decision reason unavailable.");
    assert_eq!(
        view.pending_escalations_line,
        "Pending escalations · unknown"
    );
}

#[test]
fn absent_unknown_or_unusable_explanations_show_the_same_fallback() {
    let now = Instant::now();
    let mut shell = Shell::default();
    let inputs = [
        None,
        Some(("unknown", "Unrecognized explanation")),
        Some(("future_reason", "Unrecognized explanation")),
        Some(("", "Explanation without a code")),
        Some(("foreground_changed", " \t ")),
        Some(("foreground_changed", "First line\u{2028}Second line")),
    ];
    for (sequence, input) in inputs.into_iter().enumerate() {
        let wake = input.map(|(reason_code, line)| WakeExplanationInput { reason_code, line });
        assert!(shell.apply_with_status(snapshot(sequence as u64, &[]), wake, None, now));
        let view = shell.view(now).unwrap();
        assert_eq!(view.wake_reason_code, None);
        assert_eq!(view.wake_line, "Wake decision reason unavailable.");
    }
}

#[test]
fn overlong_wake_line_stops_at_a_utf8_boundary() {
    let now = Instant::now();
    let mut shell = Shell::default();
    let prefix = "a".repeat(WAKE_LINE_MAX_BYTES - 1);
    let input = format!("{prefix}界 and the rest of the line");
    let wake = WakeExplanationInput {
        reason_code: "foreground_changed",
        line: &input,
    };
    assert!(shell.apply_with_status(snapshot(1, &[]), Some(wake), None, now));
    let view = shell.view(now).unwrap();
    assert_eq!(view.wake_reason_code, Some("foreground_changed"));
    assert_eq!(view.wake_line, prefix);
}

#[test]
fn pending_escalations_display_coarse_counts() {
    let now = Instant::now();
    let mut shell = Shell::default();
    let counts = [
        (None, "unknown"),
        (Some(0), "0"),
        (Some(1), "1"),
        (Some(2), "2–5"),
        (Some(5), "2–5"),
        (Some(6), "6+"),
        (Some(usize::MAX), "6+"),
    ];
    for (sequence, (count, label)) in counts.into_iter().enumerate() {
        assert!(shell.apply_with_status(snapshot(sequence as u64, &[]), None, count, now));
        assert_eq!(
            shell.view(now).unwrap().pending_escalations_line,
            format!("Pending escalations · {label}")
        );
    }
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
    for decision in [Decision::Approve, Decision::Deny] {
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
    assert_eq!(shell.shortcut(Shortcut::CtrlEnter, now), None);
    assert_eq!(
        shell.shortcut(Shortcut::CtrlEnter, now + MIN_FOCUSED_AGE),
        Some(DecisionIntent {
            identity: b.identity,
            decision: Decision::Approve,
        })
    );
    let later = now + MIN_FOCUSED_AGE;
    shell.focus(Some(a.identity), later);
    shell.focus(None, later);
    assert_eq!(shell.shortcut(Shortcut::Enter, later), None);
}

#[test]
fn plain_activation_requires_a_focused_safe_control() {
    let now = Instant::now();
    let review = pending(1);
    for key in [Shortcut::Enter, Shortcut::Space] {
        for decision in [Decision::Dismiss, Decision::Deny] {
            let mut shell = Shell::default();
            shell.apply(snapshot(1, &[review]), now);
            assert_eq!(shell.view(now).unwrap().focused, Focus::Status);
            assert_eq!(shell.shortcut(key, now), None);
            shell.set_focus(Focus::Control(review.identity, decision), now);
            assert_eq!(
                shell.shortcut(key, now),
                Some(DecisionIntent {
                    identity: review.identity,
                    decision,
                })
            );
        }
    }
}

#[test]
fn escape_and_window_close_dismiss_only_the_target_review() {
    let now = Instant::now();
    let ready = now + MIN_FOCUSED_AGE;
    let [a, b] = [pending(1), pending(2)];
    let mut shell = Shell::default();
    shell.apply(snapshot(1, &[a, b]), now);
    shell.focus(Some(a.identity), now);
    shell.set_focus(Focus::Control(a.identity, Decision::Approve), ready);
    assert_eq!(
        shell.view(ready).unwrap().focused,
        Focus::Control(a.identity, Decision::Approve)
    );
    let mut stale = b.identity;
    stale.proposal_hash[0] ^= 1;
    assert_eq!(shell.close_review(stale, ready), None);
    let close = DecisionIntent {
        identity: b.identity,
        decision: Decision::Dismiss,
    };
    let intent = shell.close_review(b.identity, ready).unwrap();
    assert_eq!(intent, close);
    let submission = shell.begin_dismissal(intent, 42, ready).unwrap();
    assert_eq!(shell.close_review(b.identity, ready), None);
    assert_eq!(shell.view(ready).unwrap().cards.len(), 2);
    shell.finish_dismissal(submission.send(|_| DismissalStatus::Acknowledged));
    let intent = shell.shortcut(Shortcut::Escape, ready).unwrap();
    assert_eq!(
        intent,
        DecisionIntent {
            identity: a.identity,
            decision: Decision::Dismiss,
        }
    );
    let submission = shell.begin_dismissal(intent, 42, ready).unwrap();
    shell.finish_dismissal(submission.send(|_| DismissalStatus::Acknowledged));
    let view = shell.view(ready).unwrap();
    assert_eq!(view.resident, Resident::Running);
    assert_eq!(view.focused, Focus::Status);
    assert!(view.cards.is_empty());
    assert_eq!(
        view.focus_order,
        [Focus::Status, Focus::Timeline, Focus::Health]
    );
}

#[test]
fn dismissed_identity_stays_terminal_while_a_new_review_can_be_approved() {
    let now = Instant::now();
    let ready = now + MIN_FOCUSED_AGE;
    let [old, fresh] = [pending(1), pending(2)];
    let mut shell = Shell::default();
    shell.apply(snapshot(1, &[old]), now);
    shell.focus(Some(old.identity), now);
    let view = shell.view(ready).unwrap();
    assert!(
        view.focus_order
            .contains(&Focus::Control(old.identity, Decision::Approve))
    );
    let intent = shell.shortcut(Shortcut::Escape, ready).unwrap();
    let submission = shell.begin_dismissal(intent, 42, ready).unwrap();

    shell.apply(snapshot(2, &[]), ready);
    shell.finish_dismissal(submission.send(|_| DismissalStatus::Acknowledged));
    assert!(shell.view(ready).unwrap().cards.is_empty());
    shell.apply(snapshot(3, &[old, fresh]), ready);
    shell.focus(Some(old.identity), ready);
    assert_eq!(shell.decide(old.identity, Decision::Approve, ready), None);
    assert_eq!(shell.close_review(old.identity, ready), None);
    let view = shell.view(ready).unwrap();
    assert_eq!(view.cards.len(), 1);
    assert_eq!(view.cards[0].identity, fresh.identity);
    assert!(matches!(view.cards[0].state, ReviewState::Pending(_)));

    shell.focus(Some(fresh.identity), ready);
    assert_eq!(shell.shortcut(Shortcut::CtrlEnter, ready), None);
    assert_eq!(
        shell.shortcut(Shortcut::CtrlEnter, ready + MIN_FOCUSED_AGE),
        Some(DecisionIntent {
            identity: fresh.identity,
            decision: Decision::Approve
        }),
    );
}

#[test]
fn confirmed_dismissal_sends_once_and_only_ack_clears_the_review() {
    for (result, expected_label) in [
        (DismissalStatus::Acknowledged, "已忽略，短时间内不会再提醒"),
        (DismissalStatus::Denied, "忽略请求被拒绝"),
        (
            DismissalStatus::Unavailable,
            "忽略未生效，后台程序暂无法处理",
        ),
        (DismissalStatus::NotDelivered, "未确认送达，未收到有效回复"),
    ] {
        let now = Instant::now();
        let mut shell = Shell::default();
        let review = pending(u128::MAX);
        shell.apply(snapshot(1, &[review]), now);
        let identity = shell.view(now).unwrap().cards[0].identity;
        let click = || DecisionIntent {
            identity,
            decision: Decision::Dismiss,
        };
        let submission = shell
            .begin_dismissal(click(), 1_800_000_000_123, now)
            .unwrap();
        assert!(
            shell
                .begin_dismissal(click(), 1_800_000_000_124, now)
                .is_none()
        );

        let mut calls = Vec::new();
        let completed = submission.send(|request| {
            calls.push((
                request.proposal_id(),
                request.action(),
                request.timestamp_ms(),
            ));
            result
        });
        assert_eq!(
            calls,
            [(u128::MAX, ActionKind::OpenWorkspace, 1_800_000_000_123)]
        );
        let view = shell.view(now).unwrap();
        assert_eq!(view.cards[0].identity, identity);
        assert_eq!(view.dismissal_status, None);
        assert!(view.dismissal_in_flight);
        shell.finish_dismissal(completed);

        let view = shell.view(now).unwrap();
        assert_eq!(view.dismissal_status.unwrap().label_zh_cn(), expected_label);
        assert!(!view.dismissal_in_flight);
        if result == DismissalStatus::Acknowledged {
            assert!(view.cards.is_empty());
            assert!(
                shell
                    .begin_dismissal(click(), 1_800_000_000_125, now)
                    .is_none()
            );
        } else {
            assert_eq!(view.cards[0].identity, identity);
            assert!(matches!(view.cards[0].state, ReviewState::Pending(_)));
        }
    }
}

#[test]
fn dismiss_cannot_dispatch_without_the_exact_currently_displayed_review() {
    let now = Instant::now();
    let mut shell = Shell::default();
    let a = pending(1);
    let click = || DecisionIntent {
        identity: a.identity,
        decision: Decision::Dismiss,
    };
    shell.apply(snapshot(1, &[a]), now);
    assert!(shell.begin_dismissal(click(), 10, now).is_none());
    assert_eq!(shell.view(now).unwrap().cards[0].identity, a.identity);
    shell.clear_reviews();
    assert!(shell.begin_dismissal(click(), 10, now).is_none());
    shell.apply(snapshot(2, &[pending(2)]), now);
    assert!(shell.begin_dismissal(click(), 10, now).is_none());
    shell.apply(snapshot(3, &[a]), now);
    assert!(shell.begin_dismissal(click(), 10, now).is_none());
    shell.view(now);
    let mut locked = snapshot(4, std::slice::from_ref(&a));
    locked.resident = Resident::Locked;
    shell.apply(locked, now);
    assert!(shell.begin_dismissal(click(), 10, now).is_none());
}

mod settings {
    use super::*;
    use crate::settings_confirmation::{ConfirmationEvent, WitnessError};
    use cyberspine_policy::settings::{Consent, Settings};
    use std::sync::Arc;

    struct Handler<'a> {
        expected: &'a str,
        event: Option<ConfirmationEvent>,
    }

    impl ConfirmationHandler for Handler<'_> {
        fn present(&mut self, text: &str, deadline_ms: TimestampMs) -> ConfirmationEvent {
            assert_eq!(text, self.expected);
            assert_eq!(deadline_ms, 100);
            self.event.take().expect("presented twice")
        }
    }

    fn dispatch(
        review: SettingsReview,
        event: ConfirmationEvent,
        end: TimestampMs,
    ) -> SettingsIntent {
        let mut shell = Shell::default();
        shell.apply(snapshot(1, &[]), Instant::now());
        let text = review.text().to_owned();
        let mut handler = Handler {
            expected: &text,
            event: Some(event),
        };
        let mut clock = [10, end].into_iter();
        let intent = shell.present_settings(review, &mut handler, 100, || clock.next().unwrap());
        assert!(handler.event.is_none());
        intent
    }

    #[test]
    fn only_timely_explicit_approval_can_approve() {
        use ConfirmationAudit::{Approve, Deny};
        use ConfirmationEvent as Event;
        let candidate = Settings::default();
        let revision = Arc::new(());
        for (event, end, expected) in [
            (Event::Approve, 99, Approve),
            (Event::Deny, 11, Deny(DenyReason::Rejected)),
            (Event::Timeout, 11, Deny(DenyReason::Timeout)),
            (Event::Close, 11, Deny(DenyReason::Closed)),
            (Event::Lock, 11, Deny(DenyReason::Locked)),
            (Event::Approve, 100, Deny(DenyReason::Timeout)),
            (Event::Approve, 9, Deny(DenyReason::ClockRollback)),
        ] {
            let review = SettingsReview::new(&candidate, revision.clone());
            let intent = dispatch(review, event, end);
            assert_eq!(intent.audit(), expected);
            assert_eq!(intent.consume(&candidate, &revision, end), Ok(expected));
        }
    }

    #[test]
    fn blocked_reviews_deny_without_display() {
        let mut handler = Handler {
            expected: "",
            event: None,
        };
        for (status, start, reason) in [
            (None, 10, DenyReason::Unavailable),
            (Some(Resident::Running), 100, DenyReason::Timeout),
            (Some(Resident::Locked), 10, DenyReason::Locked),
        ] {
            let mut shell = Shell::default();
            if let Some(resident) = status {
                let mut next = snapshot(1, &[]);
                next.resident = resident;
                shell.apply(next, Instant::now());
            }
            let review = SettingsReview::new(&Settings::default(), Arc::new(()));
            let intent = shell.present_settings(review, &mut handler, 100, || start);
            assert_eq!(intent.audit(), ConfirmationAudit::Deny(reason));
        }
    }

    #[test]
    fn both_decisions_reject_rebinding_and_audit_omits_payload() {
        let candidate = Settings::default();
        let changed = candidate
            .import(
                &candidate.export().replace("limbs=false", "limbs=true"),
                Consent::Explicit,
            )
            .unwrap();
        let revision = Arc::new(());
        for (approve, label) in [(true, "Approve"), (false, "Deny(Rejected)")] {
            let issue = |settings| {
                let review = SettingsReview::new(settings, revision.clone());
                let event = if approve {
                    ConfirmationEvent::Approve
                } else {
                    ConfirmationEvent::Deny
                };
                dispatch(review, event, 11)
            };
            assert_eq!(format!("{:?}", issue(&candidate).audit()), label);
            assert_eq!(format!("{:?}", issue(&changed).audit()), label);
            assert_eq!(
                issue(&candidate).consume(&candidate, &Arc::new(()), 11),
                Err(WitnessError::RevisionMismatch)
            );
            assert_eq!(
                issue(&candidate).consume(&changed, &revision, 11),
                Err(WitnessError::DigestMismatch)
            );
            assert_eq!(
                issue(&candidate).consume(&candidate, &revision, 60_011),
                Err(WitnessError::Expired)
            );
        }
    }
}
