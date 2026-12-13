use super::*;
use crate::confirmation::MIN_FOCUSED_AGE;
use crate::confirmation::review::ReviewModel;
use cyberspine_core::review::{Identity, Requester, Status, WorkspaceReview};
use std::time::{Duration, Instant};

fn snapshot(status: Status) -> WorkspaceReview {
    WorkspaceReview {
        identity: Identity {
            proposal_id: 42,
            proposal_hash: [1; 32],
            requested_by: Requester::LocalMind,
        },
        status,
    }
}

fn project<'a>(review: &ReviewView, name: Option<&'a str>) -> ConfirmationCard<'a> {
    ConfirmationCard::project(CardInput::Review {
        review,
        workspace_display_name: name,
    })
}

#[test]
fn empty_and_unavailable_have_distinct_states_without_proposal_data() {
    for (input, status) in [
        (CardInput::NoPending, CardStatus::NoPending),
        (CardInput::Unavailable, CardStatus::Unavailable),
    ] {
        let card = ConfirmationCard::project(input);
        assert_eq!(card.status, status);
        assert_eq!(card.kind, None);
        assert_eq!(card.target_label(), None);
        assert_eq!(card.expiry, None);
        assert_eq!(card.affordances, Affordances::default());
    }
}

#[test]
fn pending_uses_the_review_focus_gate_and_buckets_remaining_time() {
    use ExpiryBucket::*;

    let start = Instant::now();
    let review = snapshot(Status::Pending {
        remaining: Duration::from_secs(60),
    });
    let mut model = ReviewModel::default();
    for (elapsed, expiry, approve_enabled) in [
        (Duration::ZERO, OneMinuteOrMore, false),
        (MIN_FOCUSED_AGE, UnderOneMinute, true),
        (Duration::from_secs(50), UnderOneMinute, true),
        (Duration::from_millis(50_001), UnderTenSeconds, true),
        (Duration::from_millis(59_999), UnderTenSeconds, true),
    ] {
        let view = model.project(review, start + elapsed, true).unwrap();
        let card = project(&view, Some("Research 工作区"));
        assert_eq!(card.status, CardStatus::Pending);
        assert_eq!(card.status.label_zh_cn(), "等待确认");
        assert_eq!(card.kind, Some(ActionKind::OpenWorkspace));
        assert_eq!(card.target_label(), Some("Research 工作区"));
        assert_eq!(card.expiry, Some(expiry));
        assert_eq!(
            card.affordances,
            Affordances {
                approve_enabled,
                deny_enabled: true,
                dismiss_enabled: true,
            }
        );
    }
    let view = model
        .project(review, start + Duration::from_secs(60), true)
        .unwrap();
    let card = project(&view, Some("Research 工作区"));
    assert_eq!(card.status, CardStatus::Expired);
    assert_eq!(card.expiry, Some(Expired));
    assert_eq!(card.affordances, Affordances::default());
}

#[test]
fn invalid_or_missing_display_names_do_not_appear_or_enable_approval() {
    let now = Instant::now();
    let mut model = ReviewModel::default();
    let review = snapshot(Status::Pending {
        remaining: Duration::from_secs(60),
    });
    model.project(review, now, true).unwrap();
    let view = model.project(review, now + MIN_FOCUSED_AGE, true).unwrap();
    for name in [
        None,
        Some("  "),
        Some(".."),
        Some("/private/workspace"),
        Some(r"C:\private\workspace"),
        Some(r"\\host\share\workspace"),
        Some(r"C:private"),
        Some("private/workspace"),
        Some("workspace\nApprove"),
        Some("work\u{202e}space"),
    ] {
        let card = project(&view, name);
        assert_eq!(card.status, CardStatus::Pending);
        assert_eq!(card.target_label(), None);
        assert_eq!(
            card.affordances,
            Affordances {
                approve_enabled: false,
                deny_enabled: true,
                dismiss_enabled: true,
            }
        );
    }
}

#[test]
fn terminal_outcomes_have_no_decision_affordances() {
    for outcome in [
        Outcome::Approved,
        Outcome::Rejected,
        Outcome::Dismissed,
        Outcome::Expired,
        Outcome::Consumed,
    ] {
        let view = ReviewModel::default()
            .project(snapshot(Status::Closed(outcome)), Instant::now(), true)
            .unwrap();
        let card = project(&view, None);
        let (status, expiry) = match outcome {
            Outcome::Expired => (CardStatus::Expired, Some(ExpiryBucket::Expired)),
            Outcome::Dismissed => (CardStatus::Dismissed, None),
            _ => (CardStatus::AlreadyDecided(outcome), None),
        };
        assert_eq!(card.status, status);
        assert_eq!(card.kind, Some(ActionKind::OpenWorkspace));
        assert_eq!(card.expiry, expiry);
        assert_eq!(card.affordances, Affordances::default());
        match outcome {
            Outcome::Approved => assert_eq!(card.status.label_zh_cn(), "确认已处理"),
            Outcome::Dismissed => assert_eq!(card.status.label_zh_cn(), "已忽略"),
            _ => {}
        }
    }
}
