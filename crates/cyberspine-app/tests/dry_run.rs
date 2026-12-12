#[path = "../examples/demo/mod.rs"]
pub mod demo;

use cyberspine_actions::State;
use cyberspine_core::review::Outcome;
use cyberspine_ui::confirmation::review::ReviewState;
use demo::{Decision, run};

#[test]
fn timeline_follows_the_bound_review_and_execution() {
    let report = run(Decision::Approve).unwrap();
    assert_eq!(
        report.timeline,
        [
            "synthetic facts admitted: 2",
            "local hypothesis formed",
            "disclosure allowed: fake top brain advised asking",
            "workspace proposed",
            "confirmation ready",
            "simulated approval bound",
            "fake opener called",
            "replay refused",
            "audit checked",
        ]
    );
    assert_eq!(report.timeline, run(Decision::Approve).unwrap().timeline);
    let views = &report.views;
    assert_eq!(views[0].requester(), "top_brain");
    assert!(matches!(&views[0].state, ReviewState::Pending(card) if !card.approve_enabled));
    assert!(matches!(&views[1].state, ReviewState::Pending(card) if card.approve_enabled));
    assert_eq!(views[2].state, ReviewState::Closed(Outcome::Consumed));
    let mut hash = String::new();
    for byte in views[1].identity.proposal_hash {
        use std::fmt::Write;
        write!(hash, "{byte:02x}").unwrap();
    }
    assert!(report.events.iter().all(|e| e.proposal_hash == hash));
}

#[test]
fn only_public_projection_fields_cross_the_boundaries() {
    for decision in [Decision::Approve, Decision::Reject, Decision::Dismiss] {
        let report = run(decision).unwrap();
        let mut stdout = Vec::new();
        report.write_timeline(&mut stdout).unwrap();
        let wire = report.request.to_string();
        let data: serde_json::Value =
            serde_json::from_str(report.request["messages"][1]["content"].as_str().unwrap())
                .unwrap();
        assert_eq!(
            data["readings"],
            serde_json::json!([{"reference":0,"kind":"power","availability":"observed"}])
        );
        assert_eq!(report.resident_entries, 4); // verified chain, every detail null
        for surface in [
            wire,
            String::from_utf8(stdout).unwrap(),
            format!("{:?}", report.views),
            format!("{:?}", report.events),
            format!("{:?}", report.results),
        ] {
            for forbidden in [
                "private-canary",
                "power_detail",
                "synthetic-power",
                "online",
            ] {
                assert!(!surface.contains(forbidden));
            }
        }
    }
}

#[test]
fn rejection_and_dismissal_never_reach_executor() {
    for (decision, terminal, outcome) in [
        (Decision::Reject, State::Rejected, Outcome::Rejected),
        (Decision::Dismiss, State::Dismissed, Outcome::Dismissed),
    ] {
        let report = run(decision).unwrap();
        assert_eq!(report.opens, 0);
        assert!(report.results.is_empty());
        assert_eq!(
            report.views.last().unwrap().state,
            ReviewState::Closed(outcome)
        );
        assert_eq!(
            report.events.iter().map(|e| e.state).collect::<Vec<_>>(),
            [State::Proposed, State::Pending, terminal]
        );
    }
}

#[test]
fn changed_expiry_and_replayed_grant_cannot_authorize_another_open() {
    let report = run(Decision::Approve).unwrap();
    assert!(report.timeline.contains(&"replay refused"));
    assert_eq!(report.opens, 1);
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].outcome, Ok(()));
    assert_eq!(
        report.events.iter().map(|e| e.state).collect::<Vec<_>>(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Consumed
        ]
    );
}
