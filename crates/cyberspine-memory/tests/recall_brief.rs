use cyberspine_memory::{Authority, DigestRef, Kind, Label, Ledger, MAX_RECALL, MAX_SCAN};

fn append(ledger: &mut Ledger, at_ms: u64, expires_ms: u64, label: Label, kind: Kind) {
    ledger
        .append(
            at_ms,
            expires_ms,
            label,
            Authority::TopBrain,
            kind,
            DigestRef([0xab; 32]),
        )
        .unwrap();
}

#[test]
fn brief_uses_only_kind_age_bucket_and_recorded_stage_in_recall_order() {
    let mut ledger = Ledger::default();
    let now = 90_000_000;
    for (at, kind) in [
        (now - 86_400_000, Kind::Fact),
        (now - 3_600_000, Kind::Hypothesis),
        (now - 60_000, Kind::Proposal),
        (now - 59_999, Kind::Approval),
        (now + 1, Kind::ActionResult),
    ] {
        append(&mut ledger, at, now + 2, Label::Internal, kind);
    }

    assert_eq!(
        ledger.recall_brief(now, Label::Internal, 5),
        [
            "action result | under 1 min | recorded",
            "approval | under 1 min | recorded",
            "proposal | 1–59 min | recorded",
            "hypothesis | 1–23 h | recorded",
            "fact | 1 day or older | recorded",
        ]
    );
    assert_eq!(
        ledger.recall_brief(now, Label::Internal, 1),
        ["action result | under 1 min | recorded"]
    );
}

#[test]
fn hidden_episodes_and_summaries_cannot_change_a_lower_clearance_brief() {
    let mut ledger = Ledger::default();
    append(&mut ledger, 1, 100, Label::Public, Kind::Fact);
    append(&mut ledger, 2, 100, Label::Internal, Kind::Proposal);
    let before = ledger.recall_brief(6, Label::Internal, MAX_RECALL);
    for _ in 0..MAX_SCAN {
        append(&mut ledger, 3, 100, Label::Restricted, Kind::Approval);
    }
    append(&mut ledger, 4, 100, Label::Sensitive, Kind::ActionResult);
    let pass = ledger.pass(Label::Restricted, 5, 0, 2).unwrap();
    assert!(ledger.compact(pass).unwrap().summary.is_some());

    assert_eq!(ledger.recall_brief(6, Label::Internal, MAX_RECALL), before);
    assert_eq!(
        ledger.recall_brief(6, Label::Public, MAX_RECALL),
        before[1..]
    );
    assert_eq!(
        ledger.recall_brief(6, Label::Restricted, 2),
        [
            "summary | under 1 min | compacted",
            "action result | under 1 min | recorded",
        ]
    );
}

#[test]
fn brief_reports_empty_recall_without_exceeding_the_line_limit() {
    let mut ledger = Ledger::default();
    assert_eq!(
        ledger.recall_brief(5, Label::Public, 1),
        ["No records recalled."]
    );
    append(&mut ledger, 1, 5, Label::Public, Kind::Fact);
    append(&mut ledger, 4, 10, Label::Restricted, Kind::Proposal);
    assert_eq!(
        ledger.recall_brief(5, Label::Public, 1),
        ["No records recalled."]
    );
    assert!(ledger.recall_brief(4, Label::Restricted, 0).is_empty());
}

#[test]
fn brief_inherits_the_scan_budget_and_hard_recall_cap() {
    let mut ledger = Ledger::default();
    for _ in 0..=MAX_RECALL {
        append(&mut ledger, 1, 5, Label::Public, Kind::Fact);
    }
    for _ in 0..MAX_SCAN {
        append(&mut ledger, 2, 3, Label::Public, Kind::Fact);
    }
    assert_eq!(
        ledger.recall_brief(2, Label::Public, usize::MAX).len(),
        MAX_RECALL
    );
    assert_eq!(
        ledger.recall_brief(3, Label::Public, usize::MAX),
        ["No records recalled."]
    );
}
