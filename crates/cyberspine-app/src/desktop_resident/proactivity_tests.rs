use crate::desktop_resident::{resume, tests::Scratch, today::RecordedLock};
use cyberspine_agent::resident::Clock;
use cyberspine_agent::resident::proactivity_settings::{self, Level};
use cyberspine_app::workspace_review::{
    Offer, WorkspaceBinding, WorkspaceRegistration, WorkspaceReviews,
};
use cyberspine_executor::{OpenError, Opener};
use cyberspine_ipc::{ReviewReason, SuggestionPresentation};
use cyberspine_ipc::{WorkspaceResumeReply, today::ActivitySegment};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const APP: &str = "Editor.exe";

struct RecordingOpener(Arc<Mutex<Vec<PathBuf>>>);

impl Opener for RecordingOpener {
    fn open(&mut self, path: &Path) -> Result<(), OpenError> {
        self.0.lock().unwrap().push(path.to_owned());
        Ok(())
    }
}

fn open(scratch: &Scratch, opened: &Arc<Mutex<Vec<PathBuf>>>) -> WorkspaceReviews {
    let registration = WorkspaceRegistration {
        display_name: "Workspace".into(),
        path: scratch.0.join("workspace"),
    };
    WorkspaceReviews::open_for_resume_with_opener(
        &scratch.0.join("approvals.db"),
        &[WorkspaceBinding {
            app: APP.into(),
            registration,
        }],
        false,
        || RecordingOpener(opened.clone()),
    )
    .unwrap()
    .with_proactivity_root(scratch.0.clone())
}

fn unlock(reviews: &Mutex<WorkspaceReviews>, now: i64) -> WorkspaceResumeReply {
    resume::on_unlock(
        reviews,
        Clock {
            unix_ms: now,
            offset_minutes_east: 0,
        },
        now,
        RecordedLock {
            end_ms: now,
            before: Some(ActivitySegment {
                app: Some(APP.into()),
                start_ms: now - 61_000,
                duration_ms: 61_000,
            }),
        },
    )
}

#[test]
fn same_unlock_changes_from_quiet_to_active_to_prepared_without_restarting() {
    let scratch = Scratch::new();
    let expected_path = scratch.register_directory().path.canonicalize().unwrap();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let reviews = Mutex::new(open(&scratch, &opened));
    let now = 100_000;

    assert_eq!(unlock(&reviews, now), WorkspaceResumeReply::NoReview);
    let quiet_id = {
        let mut reviews = reviews.lock().unwrap();
        let hints = reviews.suggestion_hints(now);
        assert_eq!(hints.len(), 1);
        assert_eq!(
            hints[0].details.as_ref().unwrap().proactivity,
            Some(SuggestionPresentation::Quiet)
        );
        assert!(!hints[0].approve_enabled);
        assert!(reviews.confirmations(now).unwrap().is_empty());
        assert!(reviews.approve(hints[0].proposal_id, now).is_err());
        hints[0].proposal_id
    };

    proactivity_settings::save(&scratch.0, Level::Active).unwrap();
    assert_eq!(unlock(&reviews, now + 1), WorkspaceResumeReply::NoReview);
    {
        let mut reviews = reviews.lock().unwrap();
        let hints = reviews.suggestion_hints(now + 1);
        assert_eq!(hints.len(), 1);
        assert_eq!(
            hints[0].details.as_ref().unwrap().proactivity,
            Some(SuggestionPresentation::Active)
        );
        assert!(!hints[0].approve_enabled);
        assert!(reviews.confirmations(now + 1).unwrap().is_empty());
        assert!(!reviews.prepare_hint(quiet_id, now + 1, now + 1).unwrap());
        assert!(reviews.approve(hints[0].proposal_id, now + 1).is_err());
        assert!(opened.lock().unwrap().is_empty());
    }

    proactivity_settings::save(&scratch.0, Level::Delegate).unwrap();
    assert!(matches!(
        unlock(&reviews, now + 2),
        WorkspaceResumeReply::Ready { .. }
    ));
    let mut reviews = reviews.lock().unwrap();
    assert!(reviews.suggestion_hints(now + 2).is_empty());
    let prepared = reviews.confirmation(now + 2).unwrap().unwrap();
    assert_eq!(
        prepared.details.proactivity,
        Some(SuggestionPresentation::Delegate)
    );
    assert_eq!(prepared.details.reason, ReviewReason::Unlock);
    assert_eq!(prepared.confirmation.display_name, Some("Workspace"));
    let id = prepared.confirmation.review.identity.proposal_id;
    assert!(reviews.approve_legacy(id, now + 2).is_err());
    assert!(opened.lock().unwrap().is_empty());
    assert_eq!(reviews.approve(id, now + 3).unwrap().result, Ok(()));
    assert_eq!(*opened.lock().unwrap(), [expected_path]);
}

#[test]
fn preparing_a_hint_requires_a_second_decision_to_open() {
    let scratch = Scratch::new();
    let expected_path = scratch.register_directory().path.canonicalize().unwrap();
    let opened = Arc::new(Mutex::new(Vec::new()));
    proactivity_settings::save(&scratch.0, Level::Active).unwrap();
    let reviews = Mutex::new(open(&scratch, &opened));
    let now = 100_000;
    assert_eq!(unlock(&reviews, now), WorkspaceResumeReply::NoReview);
    let mut reviews = reviews.lock().unwrap();
    let hint = reviews.suggestion_hints(now).pop().unwrap();
    assert!(
        reviews
            .prepare_hint(hint.proposal_id, now + 1, now + 1)
            .unwrap()
    );
    assert!(
        !reviews
            .prepare_hint(hint.proposal_id, now + 1, now + 1)
            .unwrap()
    );
    assert!(reviews.approve(hint.proposal_id, now + 1).is_err());
    assert!(reviews.suggestion_hints(now + 1).is_empty());
    let card = reviews.confirmation(now + 1).unwrap().unwrap();
    assert_eq!(card.details.reason, ReviewReason::Unlock);
    assert_eq!(
        card.details.proactivity,
        Some(SuggestionPresentation::Prepared)
    );
    let id = card.confirmation.review.identity.proposal_id;
    assert_ne!(id, hint.proposal_id);
    assert!(reviews.approve_legacy(id, now + 1).is_err());
    assert!(opened.lock().unwrap().is_empty());
    assert_eq!(reviews.approve(id, now + 2).unwrap().result, Ok(()));
    assert_eq!(*opened.lock().unwrap(), [expected_path]);
}

#[test]
fn bad_setting_revokes_approval_and_falls_back_to_quiet() {
    let scratch = Scratch::new();
    scratch.register_directory();
    let opened = Arc::new(Mutex::new(Vec::new()));
    proactivity_settings::save(&scratch.0, Level::Delegate).unwrap();
    let reviews = Mutex::new(open(&scratch, &opened));
    assert!(matches!(
        unlock(&reviews, 100_000),
        WorkspaceResumeReply::Ready { .. }
    ));
    let id = reviews
        .lock()
        .unwrap()
        .current_review(100_000)
        .unwrap()
        .unwrap()
        .identity
        .proposal_id;
    std::fs::write(scratch.0.join("proactivity.conf"), "unknown").unwrap();
    assert!(reviews.lock().unwrap().approve(id, 100_001).is_err());
    assert_eq!(unlock(&reviews, 100_002), WorkspaceResumeReply::NoReview);
    let reviews = reviews.lock().unwrap();
    assert_eq!(
        reviews.suggestion_hints(100_002)[0]
            .details
            .as_ref()
            .unwrap()
            .proactivity,
        Some(SuggestionPresentation::Quiet)
    );
    assert!(opened.lock().unwrap().is_empty());
}

#[test]
fn rejection_of_a_hint_or_prepared_action_defers_the_workspace_across_restart() {
    for level in [Level::Active, Level::Delegate] {
        let scratch = Scratch::new();
        scratch.register_directory();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let now = 100_000;
        proactivity_settings::save(&scratch.0, level).unwrap();
        let reviews = Mutex::new(open(&scratch, &opened));
        unlock(&reviews, now);
        {
            let mut reviews = reviews.lock().unwrap();
            let id = match level {
                Level::Delegate => {
                    reviews
                        .current_review(now)
                        .unwrap()
                        .unwrap()
                        .identity
                        .proposal_id
                }
                _ => reviews.suggestion_hints(now)[0].proposal_id,
            };
            assert!(reviews.reject(id, now + 1, now + 1).unwrap());
        }
        drop(reviews);
        proactivity_settings::save(&scratch.0, Level::Active).unwrap();
        let mut reviews = open(&scratch, &opened);
        let offer = |reviews: &mut WorkspaceReviews, ms| {
            reviews.offer_suggestion(ms, ms, 0, ReviewReason::AppReturn)
        };
        assert!(matches!(
            offer(&mut reviews, now + 30 * 60_000),
            Ok(Offer::Skipped)
        ));
        assert!(matches!(
            offer(&mut reviews, now + 30 * 60_000 + 1),
            Ok(Offer::Suggested)
        ));
        assert!(opened.lock().unwrap().is_empty());
    }
}

#[test]
fn quiet_timeout_and_explicit_ignore_both_defer_repeat_suggestions() {
    for explicit in [false, true] {
        let scratch = Scratch::new();
        scratch.register_directory();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut reviews = open(&scratch, &opened);
        let offer = |reviews: &mut WorkspaceReviews, ms| {
            reviews.offer_suggestion(ms, ms, 0, ReviewReason::AppReturn)
        };
        let now = 100_000;
        assert!(matches!(offer(&mut reviews, now), Ok(Offer::Suggested)));
        let hint = reviews.suggestion_hints(now).pop().unwrap();
        let expires = hint.details.unwrap().expires_at_ms;
        let feedback_at = if explicit {
            assert!(reviews.dismiss(hint.proposal_id, now + 1, now + 1).unwrap());
            now + 1
        } else {
            expires
        };
        let again = feedback_at + 5 * 60_000;
        assert!(matches!(offer(&mut reviews, again - 1), Ok(Offer::Skipped)));
        assert!(reviews.suggestion_hints(again - 1).is_empty());
        assert!(matches!(offer(&mut reviews, again), Ok(Offer::Suggested)));
        assert!(opened.lock().unwrap().is_empty());
    }
}
