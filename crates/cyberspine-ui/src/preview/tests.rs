use super::*;
use crate::confirmation::MIN_FOCUSED_AGE;
use crate::shell::episode::{Episode, StageState};
use crate::shell::{AuditInput, Health, Snapshot};
use cyberspine_core::review::{Identity, Requester, Status, WorkspaceReview};
use std::time::Duration;

fn review_preview_test_fixture(now: Instant) -> Preview {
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
    let mut preview = Preview::new(now);
    preview.shell.apply(
        Snapshot {
            sequence: 1,
            resident: Resident::Running,
            health: Health {
                sensing: Availability::Observed,
                audit: Availability::Observed,
            },
            reviews: &reviews,
            audit: &[AuditInput {
                id: 1,
                at_ms: 100,
                action: "context_read",
            }],
            reduced_motion: false,
        },
        now,
    );
    preview
}

#[test]
fn default_preview_shows_disconnected_and_unavailable_rows() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
    assert!(preview.shell.view(now).is_none());
    let frame = preview.frame(now);
    assert_eq!(
        frame.rows,
        [
            "▶ Not connected",
            "Pending reviews unavailable",
            "Audit history   /   History unavailable",
            "Sensing unavailable   ·   Audit unavailable",
            "Latest episode · No data (not connected)",
        ]
    );
    assert!(!frame.ticking);
}

fn apply_episode(
    preview: &mut Preview,
    sequence: u64,
    episode: LatestEpisode,
    now: Instant,
) -> bool {
    preview.shell.apply_with_episode(
        Snapshot {
            sequence,
            resident: Resident::Running,
            health: Health {
                sensing: Availability::Observed,
                audit: Availability::Observed,
            },
            reviews: &[],
            audit: &[],
            reduced_motion: false,
        },
        None,
        None,
        episode,
        now,
    )
}

#[test]
fn connected_preview_distinguishes_missing_data_from_explicitly_not_run() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
    assert!(apply_episode(&mut preview, 1, LatestEpisode::NoData, now));
    assert_eq!(preview.frame(now).rows[1], "No pending reviews");
    assert_eq!(preview.frame(now).rows[4..], ["Latest episode · No data"]);
    assert!(apply_episode(&mut preview, 2, LatestEpisode::NotRun, now));
    assert_eq!(
        preview.frame(now).rows[4..],
        ["Latest episode · Loop not run yet"]
    );
}

#[test]
fn complete_episode_renders_the_observed_stages_in_order() {
    use StageState::*;

    let now = Instant::now();
    let mut preview = Preview::new(now);
    let latest = LatestEpisode::Recorded(Episode {
        sensed: Done,
        wake_decision: Escalated,
        brief_sent: Done,
        plan_received: Done,
        action_proposed: Done,
        approval: Done,
        executed: Done,
        result: Done,
    });
    assert!(apply_episode(&mut preview, 2, latest, now));
    assert!(!apply_episode(&mut preview, 1, LatestEpisode::NotRun, now));
    assert_eq!(
        preview.frame(now).rows[4..],
        [
            "Latest episode · Complete",
            "Sensing · Done",
            "Wake decision · Escalated",
            "Escalation brief · Done",
            "Plan received · Done",
            "Action proposed · Done",
            "Approval · Done",
            "Execution · Done",
            "Journal result · Done",
        ]
    );
    assert!(apply_episode(&mut preview, 3, LatestEpisode::NoData, now));
    assert_eq!(preview.frame(now).rows[4..], ["Latest episode · No data"]);
}

#[test]
fn incomplete_episode_preserves_denial_and_unobserved_stages() {
    use StageState::*;

    let now = Instant::now();
    let mut preview = Preview::new(now);
    let latest = LatestEpisode::Recorded(Episode {
        sensed: Done,
        wake_decision: Escalated,
        brief_sent: Done,
        plan_received: Done,
        action_proposed: Done,
        approval: Denied,
        ..Episode::default()
    });
    assert!(apply_episode(&mut preview, 1, latest, now));
    assert_eq!(
        preview.frame(now).rows[4..],
        [
            "Latest episode · Incomplete",
            "Sensing · Done",
            "Wake decision · Escalated",
            "Escalation brief · Done",
            "Plan received · Done",
            "Action proposed · Done",
            "Approval · Denied",
            "Execution · Unknown",
            "Journal result · Unknown",
        ]
    );
}

#[test]
fn disconnected_preview_navigates_without_review_controls_and_resets_on_blur() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
    for (shift, expected_focus) in [
        (false, Focus::Timeline),
        (false, Focus::Health),
        (false, Focus::Status),
        (true, Focus::Health),
        (true, Focus::Timeline),
        (true, Focus::Status),
    ] {
        assert!(preview.key("tab", false, shift, now));
        assert_eq!(preview.shell.focused(), expected_focus);
        for (key, ctrl) in [
            ("enter", false),
            ("space", false),
            ("escape", false),
            ("enter", true),
            ("f6", false),
        ] {
            assert!(!preview.key(key, ctrl, false, now));
        }
        assert_eq!(preview.last, None);
    }
    assert!(preview.key("tab", false, false, now));
    assert_eq!(
        preview.frame(now).rows[2],
        "▶ Audit history   /   History unavailable"
    );
    preview.blur(now);
    assert_eq!(preview.frame(now).rows[0], "▶ Not connected");
}

#[test]
fn approval_requires_fresh_focus_and_explicit_chord() {
    let now = Instant::now();
    let mut preview = review_preview_test_fixture(now);
    preview.key("tab", false, false, now);
    preview.key("enter", true, false, now);
    assert_eq!(preview.last, None);
    let later = now + MIN_FOCUSED_AGE;
    preview.blur(later);
    preview.key("tab", false, false, later);
    preview.key("enter", true, false, later);
    assert_eq!(preview.last, None);
    let ready = later + MIN_FOCUSED_AGE;
    for _ in 0..2 {
        preview.key("tab", false, false, ready);
    }
    assert!(preview.frame(ready).rows.join("").contains("▶ Approve"));
    assert!(!preview.key("enter", false, false, ready));
    assert!(!preview.key("space", false, false, ready));
    assert!(!preview.key("enter", true, true, ready));
    assert_eq!(preview.last, None);
    preview.key("enter", true, false, ready);
    assert_eq!(preview.last, Some(Decision::Approve));
    assert_eq!(preview.shell.view(ready).unwrap().focused, Focus::Status);
    let text = preview.frame(ready).rows.join("");
    assert!(!text.contains("local_mind"));
    assert!(text.contains("top_brain"));
    assert!(text.contains("Nothing sent"));
}

#[test]
fn reverse_navigation_deny_and_dismiss_leave_history_alone() {
    let now = Instant::now();
    let mut preview = review_preview_test_fixture(now);
    let history = preview.frame(now).rows[5].clone();
    for _ in 0..3 {
        preview.key("tab", false, true, now);
    }
    preview.key("space", false, false, now);
    assert_eq!(preview.last, Some(Decision::Deny));
    assert!(!preview.frame(now).rows.join("").contains("top_brain"));
    preview.key("tab", false, false, now);
    preview.key("escape", false, false, now);
    assert_eq!(preview.last, Some(Decision::Dismiss));
    let frame = preview.frame(now);
    assert!(frame.ticking);
    assert!(frame.rows[1].contains("local_mind"));
    assert_eq!(frame.rows[3], history);
    assert!(
        frame
            .rows
            .iter()
            .any(|row| row.contains("Dismiss   ·   Nothing sent"))
    );
}

#[test]
fn expired_focus_does_not_transfer_to_next_review() {
    let now = Instant::now();
    let mut preview = review_preview_test_fixture(now);
    preview.key("tab", false, false, now);
    let expiry = now + Duration::from_secs(60);
    assert!(!preview.key("enter", true, false, expiry));
    assert_eq!(preview.shell.view(expiry).unwrap().focused, Focus::Status);
    assert_eq!(preview.last, None);
    assert!(preview.frame(expiry).rows.join("").contains("top_brain"));
    assert!(!preview.frame(expiry + Duration::from_secs(60)).ticking);
}
