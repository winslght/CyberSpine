use super::*;
use crate::confirmation::MIN_FOCUSED_AGE;

#[test]
fn fixture_cycle_projects_only_safe_labels_and_resets_focus() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
    let initial = preview.frame(now).rows;
    let text = initial.join("\n");
    assert!(text.contains("Running   ·   Reduced motion off"));
    assert!(text.contains("Disclosure blocked  ·  Other  ·  Context read"));
    assert!(text.contains("Low risk   ·   local_mind   ·   60s"));
    assert!(text.contains("top_brain   ·   120s"));
    for forbidden in ["fixture_unknown", "proposal", "171, 171", "Approve"] {
        assert!(!text.contains(forbidden));
    }
    for (state, health) in [
        (
            "Paused",
            "Sensing unavailable   ·   Audit temporarily unavailable",
        ),
        (
            "Quiet",
            "Sensing temporarily unavailable   ·   Audit observed",
        ),
        ("Locked", "Sensing unavailable   ·   Audit unavailable"),
    ] {
        preview.key("tab", false, false, now);
        preview.key("f6", false, false, now);
        let frame = preview.frame(now);
        assert_eq!(frame.rows[0], format!("▶ {state}   ·   Reduced motion on"));
        assert!(frame.rows.iter().any(|row| row == health));
        assert_eq!(frame.ticking, state != "Locked");
    }
    let locked = preview.frame(now).rows.join("\n");
    assert!(locked.contains("History unavailable"));
    assert!(!locked.contains("workspace"));
    preview.key("tab", false, false, now);
    assert_eq!(preview.shell.view(now).unwrap().focused, Focus::Timeline);
    assert!(!preview.key("escape", false, false, now));
    preview.key("f6", false, false, now);
    assert_eq!(preview.frame(now).rows, initial);
}

#[test]
fn approval_requires_fresh_focus_and_explicit_chord() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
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
    let mut preview = Preview::new(now);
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
    assert!(!frame.ticking);
    assert!(frame.rows.contains(&history));
}

#[test]
fn expired_focus_does_not_transfer_to_next_review() {
    let now = Instant::now();
    let mut preview = Preview::new(now);
    preview.key("tab", false, false, now);
    let expiry = now + Duration::from_secs(60);
    assert!(!preview.key("enter", true, false, expiry));
    assert_eq!(preview.shell.view(expiry).unwrap().focused, Focus::Status);
    assert_eq!(preview.last, None);
    assert!(preview.frame(expiry).rows.join("").contains("top_brain"));
    assert!(!preview.frame(expiry + Duration::from_secs(60)).ticking);
}
