//! Exercise the portable modules without adding Cargo edges to the approval crate.
#[path = "../../cyberspine-ui/src/confirmation.rs"]
pub mod confirmation;
#[path = "../../cyberspine-executor/src/lib.rs"]
pub mod executor;
pub use confirmation as ui;

use cyberspine_actions::{
    ActionProposal, ApprovalBook, Error, IdentityDigests, OpenWorkspace, ProposalId, Registry,
    Source, State,
};
use cyberspine_core::RiskLevel;
use cyberspine_journal::episode::{EpisodeJournal, LimbOutcome, MinuteBucket, Stage, StageState};
use cyberspine_policy::{Policy, hex_digest};
use cyberspine_store::approvals::{Ledger, Transition};
use executor::{AuditRecord, EpisodeAttempt, Executor, OpenError, Opener, Refusal};
use std::cell::Cell;
use std::num::NonZeroU128;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NONCE: NonZeroU128 = NonZeroU128::MAX;
const ID: ProposalId = ProposalId(42);
const DEADLINE: i64 = 3000;
const APPROVE: ui::Event = ui::Event::Approve(ui::ApprovalGesture::ActivateApproveButton);

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct FakeOpener<'a> {
    calls: &'a Cell<usize>,
    target: &'a Path,
    ledger: &'a Path,
}

impl Opener for FakeOpener<'_> {
    fn open(&mut self, directory: &Path) -> Result<(), OpenError> {
        assert_eq!(directory, self.target.canonicalize().unwrap());
        // A separate connection must see the commit before the first side effect.
        let rows = Ledger::open(self.ledger).unwrap().records().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3].id, ID.0);
        assert!(matches!(rows[3].metadata.transition, Transition::Consumed));
        self.calls.set(self.calls.get() + 1);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum Scenario {
    ApproveAndReplay,
    Reject,
    Dismiss,
    ExpireDuringReview,
    ExpireAfterApproval,
    ChangeIdentity,
}

fn review(case: Scenario, deadline: i64) -> (ui::State, i64) {
    use Scenario::*;
    let origin = Instant::now();
    let at = |ms: i64| origin + Duration::from_millis(ms.try_into().unwrap());
    let summary = ui::Summary {
        action: ui::ActionKind::OpenWorkspace,
        target: ui::TargetClass::RegisteredWorkspace,
        risk: RiskLevel::Low,
    };
    let mut model = ui::ConfirmationModel::present(summary, at(100), at(deadline));
    model.handle(ui::Event::FocusGained, at(100));
    assert!(!model.view(at(100)).unwrap().approve_enabled);
    assert!(model.view(at(1100)).unwrap().approve_enabled);
    let (input, now) = match case {
        Reject => (ui::Event::Reject, 1100),
        Dismiss => (ui::Event::KeyboardEscape, 1100),
        ExpireDuringReview => (APPROVE, DEADLINE),
        _ => (APPROVE, 1100),
    };
    let decision = model.handle(input, at(now));
    assert!(model.view(at(now)).is_none());
    (decision, now)
}

fn run(case: Scenario) {
    use Scenario::*;
    use State::*;

    let base = std::env::temp_dir().join(format!("private-flow-{}-{case:?}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let scratch = Scratch(base);
    let ledger = scratch.0.join("book.db");
    let target = scratch.0.join("private-target");
    std::fs::create_dir(&target).unwrap();
    let calls = Cell::new(0);
    let pair = OpenWorkspace::new("private-workspace", "private-opener").unwrap();
    let mut executor = Executor::register(
        pair.clone(),
        &target,
        std::slice::from_ref(&scratch.0),
        FakeOpener {
            calls: &calls,
            target: &target,
            ledger: &ledger,
        },
    )
    .unwrap();
    let open_book = || {
        let mut registry = Registry::new(7);
        registry
            .register(
                pair.clone(),
                IdentityDigests {
                    target: [1; 32],
                    opener: [2; 32],
                },
            )
            .unwrap();
        ApprovalBook::open(&ledger, registry, 1000).unwrap()
    };
    let mut book = open_book();
    let mut policy = Policy::default();
    policy
        .approved_workspaces
        .insert(pair.workspace_id.as_str().to_owned());
    book.port(&policy, Source::LocalMind, ID, 0, DEADLINE)
        .propose(pair.clone())
        .unwrap();
    let challenge = book.request_confirmation(ID, NONCE, 100).unwrap();
    let snapshot = book.pending(&challenge).unwrap().clone();
    assert_eq!(snapshot.action, pair);

    let (decision, now) = review(case, snapshot.expires_at_ms);
    let mut events = Vec::new();
    match decision {
        ui::State::Rejected => book.reject(&challenge, now).unwrap(),
        ui::State::Dismissed => book.dismiss(&challenge, now).unwrap(),
        ui::State::Expired => book.advance(now).unwrap(),
        ui::State::Presented => panic!("review still pending"),
        ui::State::Approved => {
            let grant = book.approve(&challenge, now).unwrap();
            let mut candidate = snapshot.clone();
            if matches!(case, ChangeIdentity) {
                candidate.identities.target[0] ^= 1;
                assert!(matches!(
                    book.recover_approval(&candidate, NONCE, now),
                    Err(Error::BindingMismatch)
                ));
            }
            let replay = matches!(case, ApproveAndReplay)
                .then(|| book.recover_approval(&snapshot, NONCE, now).unwrap());
            let dispatch = if matches!(case, ExpireAfterApproval) {
                DEADLINE
            } else {
                now + 1
            };
            let mut journal = EpisodeJournal::default();
            let mut attempt =
                |book: &mut ApprovalBook, approval, candidate: &ActionProposal, now_ms| {
                    let id = journal.start().unwrap();
                    let result = executor
                        .execute_for_episode(
                            book,
                            approval,
                            candidate,
                            &policy,
                            EpisodeAttempt {
                                journal: &mut journal,
                                id,
                                now_ms,
                            },
                        )
                        .unwrap();
                    let stage = journal.rows().next_back().unwrap().stage(Stage::Executed);
                    (result, stage)
                };
            let receipt = |outcome| StageState::LimbOutcome {
                bucket: MinuteBucket::from_unix_ms(0),
                outcome,
            };
            let result = attempt(&mut book, grant, &candidate, dispatch);
            let refused = (Err(Refusal::Authorization), receipt(LimbOutcome::NotRun));
            if let Some(stale) = replay {
                assert_eq!(result, (Ok(()), receipt(LimbOutcome::Completed)));
                assert_eq!(calls.get(), 1);
                events.extend(book.drain_events());
                drop(book);
                book = open_book();
                assert_eq!(attempt(&mut book, stale, &snapshot, dispatch + 1), refused);
            } else {
                assert_eq!(result, refused);
            }
        }
    }
    events.extend(book.drain_events());
    let expected: &[State] = match case {
        ApproveAndReplay => &[Proposed, Pending, Approved, Consumed],
        Reject => &[Proposed, Pending, Rejected],
        Dismiss => &[Proposed, Pending, Dismissed],
        ExpireDuringReview => &[Proposed, Pending, Expired],
        ExpireAfterApproval => &[Proposed, Pending, Approved, Expired],
        ChangeIdentity => &[Proposed, Pending, Approved],
    };
    assert_eq!(events.iter().map(|e| e.state).collect::<Vec<_>>(), expected);
    assert_eq!(calls.get(), usize::from(matches!(case, ApproveAndReplay)));
    if !matches!(case, ChangeIdentity) {
        let check_at = match case {
            ExpireAfterApproval | ExpireDuringReview => DEADLINE,
            _ => now + 2,
        };
        assert!(matches!(
            book.recover_approval(&snapshot, NONCE, check_at),
            Err(Error::InvalidTransition)
        ));
    }
    drop(book);
    check_history(&ledger, &events);
    let audit = |outcome| AuditRecord {
        action_kind: "open_workspace",
        outcome,
        target_digest: hex_digest(b"workspace/v1\0private-workspace\0private-opener"),
    };
    let refused = audit(Err(Refusal::Authorization));
    let attempts = executor.drain_audit();
    match case {
        ApproveAndReplay => assert_eq!(attempts, [audit(Ok(())), refused]),
        ChangeIdentity | ExpireAfterApproval => assert_eq!(attempts, [refused]),
        _ => assert!(attempts.is_empty()),
    }
}

fn check_history(ledger: &Path, events: &[cyberspine_actions::Event]) {
    let rows = Ledger::open(ledger).unwrap().records().unwrap();
    assert_eq!(rows.len(), events.len());
    for (row, event) in rows.iter().zip(events) {
        assert_eq!((row.id, row.at_ms), (ID.0, event.at_ms));
        let persisted = match row.metadata.transition {
            Transition::Proposed { .. } => State::Proposed,
            Transition::Pending { .. } => State::Pending,
            Transition::Approved => State::Approved,
            Transition::Rejected { .. } => State::Rejected,
            Transition::Dismissed { .. } => State::Dismissed,
            Transition::Expired => State::Expired,
            Transition::Consumed => State::Consumed,
        };
        assert_eq!((event.id, event.state), (ID, persisted));
        assert_eq!(row.metadata.proposal_hash, events[0].proposal_hash);
        assert_eq!(event.proposal_hash, events[0].proposal_hash);
        let metadata = serde_json::to_string(&row.metadata).unwrap();
        assert!(!metadata.contains("private-"));
        assert!(!metadata.contains(&NONCE.to_string()));
    }
}

#[test]
fn approved_once_even_across_reopen() {
    run(Scenario::ApproveAndReplay);
}
#[test]
fn reflex_proposal_cannot_open_on_rejection_and_cooldown_survives_restart() {
    let base = std::env::temp_dir().join(format!("plugin-reflex-approval-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let scratch = Scratch(base);
    let ledger = scratch.0.join("book.db");
    let pair = OpenWorkspace::new("registered-workspace", "registered-opener").unwrap();
    let open = || {
        let mut registry = Registry::new(1);
        registry
            .register(
                pair.clone(),
                IdentityDigests {
                    target: [1; 32],
                    opener: [2; 32],
                },
            )
            .unwrap();
        ApprovalBook::open(&ledger, registry, 1_000).unwrap()
    };
    let policy = Policy {
        approved_workspaces: [pair.workspace_id.as_str().to_owned()].into(),
        ..Policy::default()
    };
    let mut book = open();
    book.port(&policy, Source::PluginReflex, ID, 0, DEADLINE)
        .propose(pair.clone())
        .unwrap();
    let pending = book.request_confirmation(ID, NONCE, 100).unwrap();
    assert_eq!(
        book.workspace_review(&pending, 100)
            .unwrap()
            .identity
            .requested_by,
        cyberspine_core::review::Requester::PluginReflex
    );
    book.reject(&pending, 200).unwrap();
    assert!(book.approve(&pending, 201).is_err());
    drop(book);
    assert_eq!(
        open()
            .port(
                &policy,
                Source::PluginReflex,
                ProposalId(ID.0 + 1),
                300,
                DEADLINE
            )
            .propose(pair),
        Err(Error::CoolingDown)
    );
}

#[test]
fn rejected() {
    run(Scenario::Reject);
}
#[test]
fn dismissed() {
    run(Scenario::Dismiss);
}
#[test]
fn expired_during_review() {
    run(Scenario::ExpireDuringReview);
}
#[test]
fn expired_before_dispatch() {
    run(Scenario::ExpireAfterApproval);
}
#[test]
fn changed_identity_same_pair() {
    run(Scenario::ChangeIdentity);
}

#[test]
fn local_proposal_card_projects_only_registered_label_and_expiry_bucket() {
    use ui::card::{CardInput, CardStatus, ConfirmationCard, ExpiryBucket};
    use ui::review::ReviewModel;

    let pair = OpenWorkspace::new("sensitive_canary", "restricted_canary").unwrap();
    let identities = IdentityDigests {
        target: [0x9a; 32],
        opener: [0xab; 32],
    };
    let mut registry = Registry::new(7);
    for invalid in [
        "/raw-path-canary/workspace",
        r"C:\raw-path-canary\workspace",
        "name\nApprove",
        "name\u{202e}",
        " .. ",
    ] {
        assert_eq!(
            registry.register_named(pair.clone(), identities, invalid),
            Err(Error::InvalidDisplayName)
        );
    }
    registry
        .register_named(pair.clone(), identities, "  Research 工作区  ")
        .unwrap();
    assert_eq!(
        registry.register_named(pair.clone(), identities, "Replacement"),
        Err(Error::DuplicatePair)
    );
    let policy = Policy {
        approved_workspaces: [pair.workspace_id.as_str().to_owned()].into(),
        ..Policy::default()
    };
    let mut book = ApprovalBook::new(registry, 1000).unwrap();
    let deadline = 60_123;
    book.port(&policy, Source::LocalMind, ID, 0, deadline)
        .propose(pair)
        .unwrap();
    let challenge = book.request_confirmation(ID, NONCE, 100).unwrap();
    let origin = Instant::now();
    let mut model = ReviewModel::default();

    for (now, status, bucket, approve) in [
        (
            100,
            CardStatus::Pending,
            ExpiryBucket::OneMinuteOrMore,
            false,
        ),
        (
            1100,
            CardStatus::Pending,
            ExpiryBucket::UnderOneMinute,
            true,
        ),
        (
            50_124,
            CardStatus::Pending,
            ExpiryBucket::UnderTenSeconds,
            true,
        ),
        (deadline, CardStatus::Expired, ExpiryBucket::Expired, false),
    ] {
        let input = book.workspace_confirmation(&challenge, now).unwrap();
        let at = origin + Duration::from_millis(now as u64);
        let review = model.project(input.review, at, true).unwrap();
        let card = ConfirmationCard::project(CardInput::Review {
            review: &review,
            workspace_display_name: input.display_name,
        });
        assert_eq!(card.status, status);
        assert_eq!(card.target_label(), Some("Research 工作区"));
        assert_eq!(card.expiry, Some(bucket));
        assert_eq!(card.affordances.approve_enabled, approve);
        let rendered = format!("{card:?}");
        for private in [
            "sensitive_canary",
            "restricted_canary",
            "raw-path-canary",
            "proposal_hash",
            "remaining",
            "60123",
        ] {
            assert!(!rendered.contains(private), "{rendered}");
        }
    }
}

/// No executor or filesystem. Feed only the agent's public snapshot to the UI.
#[test]
fn in_memory_confirmation_projection() {
    use cyberspine_core::review::Outcome;
    use ui::review::{ReviewModel, ReviewState};

    let pair = OpenWorkspace::new("sensitive_canary", "restricted_canary").unwrap();
    let policy = Policy {
        approved_workspaces: [pair.workspace_id.as_str().to_owned()].into(),
        ..Policy::default()
    };
    for (source, label, outcome) in [
        (Source::McpClient, "mcp", Outcome::Rejected),
        (Source::TopBrain, "top_brain", Outcome::Dismissed),
        (Source::LocalMind, "local_mind", Outcome::Expired),
        (Source::TopBrain, "top_brain", Outcome::Consumed),
    ] {
        let mut registry = Registry::new(7);
        registry
            .register(
                pair.clone(),
                IdentityDigests {
                    target: [1; 32],
                    opener: [2; 32],
                },
            )
            .unwrap();
        let mut book = ApprovalBook::new(registry, 1000).unwrap();
        book.port(&policy, source, ID, 0, DEADLINE)
            .propose(pair.clone())
            .unwrap();
        let challenge = book.request_confirmation(ID, NONCE, 100).unwrap();
        let origin = Instant::now();
        let mut model = ReviewModel::default();
        let mut render = |book: &ApprovalBook, ms: i64| {
            let review = book.workspace_review(&challenge, ms).unwrap();
            let view = model
                .project(review, origin + Duration::from_millis(ms as u64), true)
                .unwrap();
            assert_eq!(view.identity.proposal_id, ID.0);
            assert_eq!(view.requester(), label);
            assert_eq!(view.reviewer(), "ui");
            let rendered = format!("{view:?}");
            for canary in ["sensitive_canary", "restricted_canary"] {
                assert!(!rendered.contains(canary));
            }
            view
        };
        let first = render(&book, 100);
        let events = book.drain_events();
        assert_eq!(events.len(), 2);
        assert_eq!(
            first
                .identity
                .proposal_hash
                .map(|b| format!("{b:02x}"))
                .concat(),
            events[1].proposal_hash
        );
        let ready = render(&book, 1100);
        assert_eq!(first.identity, ready.identity);
        let ReviewState::Pending(card) = ready.state else {
            panic!()
        };
        assert!(card.approve_enabled);
        assert_eq!(card.remaining, Duration::from_millis(1900));

        match outcome {
            Outcome::Rejected => book.reject(&challenge, 1100).unwrap(),
            Outcome::Dismissed => book.dismiss(&challenge, 1100).unwrap(),
            Outcome::Expired => book.advance(DEADLINE).unwrap(),
            Outcome::Consumed => {
                let candidate = book.pending(&challenge).unwrap().clone();
                let grant = book.approve(&challenge, 1100).unwrap();
                assert_eq!(
                    render(&book, 1100).state,
                    ReviewState::Closed(Outcome::Approved)
                );
                book.consume(&grant, &candidate, &policy, 1101).unwrap();
                assert_eq!(
                    book.consume(&grant, &candidate, &policy, 1102),
                    Err(Error::InvalidTransition)
                );
            }
            Outcome::Approved => unreachable!(),
        }
        let check_at = if outcome == Outcome::Expired {
            DEADLINE
        } else {
            1102
        };
        let final_view = render(&book, check_at);
        assert_eq!(final_view.identity, first.identity);
        assert_eq!(final_view.state, ReviewState::Closed(outcome));
        let fresh = book.workspace_review(&challenge, check_at).unwrap();
        assert_eq!(
            ReviewModel::default().project(fresh, origin, true),
            Some(final_view)
        );
    }
}
