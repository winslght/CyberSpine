use super::journal_episode_lines;
use cyberspine_journal::episode::{Code, EpisodeJournal, LimbOutcome, MinuteBucket};

#[test]
fn an_empty_journal_has_an_explicit_empty_state() {
    let journal = EpisodeJournal::default();
    assert_eq!(
        journal_episode_lines(journal.rows().next_back()),
        ["Latest episode · No episode recorded"]
    );
}

#[test]
fn a_result_leaves_unobserved_stages_unrecorded() {
    let mut journal = EpisodeJournal::default();
    let id = journal.start().unwrap();
    journal
        .record(id, MinuteBucket::from_unix_ms(59_999), Code::Stopped)
        .unwrap();

    assert_eq!(
        journal_episode_lines(journal.rows().next_back()),
        [
            "Latest episode · Incomplete",
            "Sensing · Not recorded",
            "Wake decision · Not recorded",
            "Escalation brief · Not recorded",
            "Plan received · Not recorded",
            "Action proposed · Not recorded",
            "Approval · Not recorded",
            "Execution · Not recorded",
            "Journal result · Stopped · Unix minute 0",
        ]
    );
}

#[test]
fn execution_observation_and_receipts_preserve_their_distinct_outcomes() {
    let observation = MinuteBucket::from_unix_ms(119_999);
    let receipt = MinuteBucket::from_unix_ms(120_001);
    for (outcome, heading, execution) in [
        (
            None,
            "Incomplete",
            "Observed (limb receipt missing) · Unix minute 1",
        ),
        (
            Some(LimbOutcome::Completed),
            "Complete",
            "Completed · Unix minute 2",
        ),
        (
            Some(LimbOutcome::Failed),
            "Complete",
            "Failed · Unix minute 2",
        ),
        (
            Some(LimbOutcome::Unknown),
            "Incomplete",
            "Unknown · Unix minute 2",
        ),
        (
            Some(LimbOutcome::NotRun),
            "Complete",
            "Not run · Unix minute 2",
        ),
    ] {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        for code in [
            Code::Sensed,
            Code::WakeEscalate,
            Code::BriefSent,
            Code::PlanReceived,
            Code::ActionProposed,
            Code::Approved,
            Code::Succeeded,
        ] {
            journal.record(id, observation, code).unwrap();
        }
        if outcome != Some(LimbOutcome::NotRun) {
            journal.record(id, observation, Code::Executed).unwrap();
        }
        if let Some(outcome) = outcome {
            journal.record_limb_receipt(id, receipt, outcome).unwrap();
        }

        assert_eq!(
            journal_episode_lines(journal.rows().next_back()),
            [
                &format!("Latest episode · {heading}"),
                "Sensing · Done · Unix minute 1",
                "Wake decision · Escalated · Unix minute 1",
                "Escalation brief · Done · Unix minute 1",
                "Plan received · Done · Unix minute 1",
                "Action proposed · Done · Unix minute 1",
                "Approval · Approved · Unix minute 1",
                &format!("Execution · {execution}"),
                "Journal result · Succeeded · Unix minute 1",
            ]
        );
    }
}

#[test]
fn terminal_and_wake_codes_keep_their_own_labels() {
    for (wake, wake_label, approval, approval_label, result, result_label) in [
        (
            Code::WakeQuiet,
            "Quiet",
            Code::Rejected,
            "Rejected",
            Code::Failed,
            "Failed",
        ),
        (
            Code::WakeDeferred,
            "Deferred",
            Code::ApprovalExpired,
            "Expired",
            Code::Indeterminate,
            "Indeterminate",
        ),
    ] {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        let bucket = MinuteBucket::from_unix_ms(180_000);
        for code in [wake, approval, result] {
            journal.record(id, bucket, code).unwrap();
        }

        let lines = journal_episode_lines(journal.rows().next_back());
        assert_eq!(
            lines[2],
            format!("Wake decision · {wake_label} · Unix minute 3")
        );
        assert_eq!(
            lines[6],
            format!("Approval · {approval_label} · Unix minute 3")
        );
        assert_eq!(
            lines[8],
            format!("Journal result · {result_label} · Unix minute 3")
        );
    }
}
