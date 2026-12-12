use super::*;
use Source::*;

fn pair(workspace: &str, opener: &str) -> OpenWorkspace {
    OpenWorkspace::new(workspace, opener).unwrap()
}

fn setup() -> (ApprovalBook, Policy) {
    let mut registry = Registry::default();
    for target in [
        pair("demo", "edit"),
        pair("demo", "view"),
        pair("other", "edit"),
    ] {
        registry.register(target).unwrap();
    }
    let policy = Policy {
        approved_workspaces: ["demo".into(), "other".into()].into(),
        ..Policy::default()
    };
    (ApprovalBook::new(registry, 20).unwrap(), policy)
}

const ID: ProposalId = ProposalId(1);
const NONCE: NonZeroU128 = NonZeroU128::new(7).unwrap();

fn proposed() -> (ApprovalBook, Policy) {
    let (mut book, policy) = setup();
    book.port(&policy, LocalMind, ID, 10, 100)
        .propose(pair("demo", "edit"))
        .unwrap();
    (book, policy)
}

fn pending() -> (ApprovalBook, Policy, Challenge, ActionProposal) {
    let (mut book, policy) = proposed();
    let challenge = book.request_confirmation(ID, NONCE, 11).unwrap();
    let candidate = book.pending(&challenge).unwrap().clone();
    (book, policy, challenge, candidate)
}

#[test]
fn consume_once_and_audit_only_metadata() {
    let (mut book, policy, challenge, candidate) = pending();
    assert_eq!(
        challenge.binding,
        "5d79ad14e553a19e272aed592588b39bcbbd455945494632225debeca9f87995"
    );
    let approval = book.approve(&challenge, 12).unwrap();
    book.consume(&approval, &candidate, &policy, 13).unwrap();
    assert_eq!(
        book.consume(&approval, &candidate, &policy, 13),
        Err(Error::InvalidTransition)
    );
    assert_eq!(
        book.port(&policy, TopBrain, ID, 14, 100)
            .propose(candidate.action),
        Err(Error::DuplicateProposal)
    );
    let events = book.drain_events();
    let expected = [
        (State::Proposed, Actor::Source(LocalMind), 10),
        (State::Pending, Actor::Agent, 11),
        (State::Approved, Actor::NativeUser, 12),
        (State::Consumed, Actor::Agent, 13),
    ];
    assert_eq!(events.len(), expected.len());
    for (event, (state, actor, at_ms)) in events.into_iter().zip(expected) {
        assert_eq!(
            event,
            Event {
                state,
                actor,
                at_ms,
                id: ID,
                proposal_hash: "18c30b44c3a78583043de2904400510edee35fcc2d34fc08b401a53a8e5a9ef3"
                    .into()
            }
        );
    }
    assert!(book.drain_events().is_empty());
}

#[test]
fn every_field_changes_the_binding() {
    let (mut book, policy, challenge, original) = pending();
    let approval = book.approve(&challenge, 12).unwrap();
    for changed in [
        ActionProposal {
            id: ProposalId(2),
            ..original.clone()
        },
        ActionProposal {
            source: McpClient,
            ..original.clone()
        },
        ActionProposal {
            created_at_ms: 9,
            ..original.clone()
        },
        ActionProposal {
            expires_at_ms: 101,
            ..original.clone()
        },
        ActionProposal {
            action: pair("demo", "view"),
            ..original.clone()
        },
        ActionProposal {
            action: pair("other", "edit"),
            ..original.clone()
        },
    ] {
        assert_ne!(changed.binding(NONCE), challenge.binding);
        assert_eq!(
            book.consume(&approval, &changed, &policy, 13),
            Err(Error::BindingMismatch)
        );
    }
    book.consume(&approval, &original, &policy, 13).unwrap();
}

#[test]
fn expiry_is_exclusive_and_irreversible() {
    let (mut book, policy, challenge, candidate) = pending();
    let approval = book.approve(&challenge, 99).unwrap();
    for now in [100, 101] {
        assert_eq!(
            book.consume(&approval, &candidate, &policy, now),
            Err(Error::InvalidTransition)
        );
    }
    assert_eq!(
        book.consume(&approval, &candidate, &policy, 99),
        Err(Error::ClockRollback)
    );
    assert_eq!(
        book.drain_events()
            .iter()
            .map(|e| e.state)
            .collect::<Vec<_>>(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Expired
        ]
    );
}

#[test]
fn proposed_and_pending_expire_without_a_decision() {
    let (mut book, _) = proposed();
    assert!(matches!(
        book.request_confirmation(ID, NONCE, 100),
        Err(Error::InvalidTransition)
    ));
    assert_eq!(book.drain_events().last().unwrap().state, State::Expired);
    let (mut book, _, challenge, _) = pending();
    assert!(matches!(
        book.approve(&challenge, 100),
        Err(Error::InvalidTransition)
    ));
    assert_eq!(book.reject(&challenge, 101), Err(Error::InvalidTransition));
    assert_eq!(book.drain_events().last().unwrap().state, State::Expired);
}

#[test]
fn cooldown_spans_sources_but_only_the_rejected_pair() {
    let (mut book, policy, challenge, candidate) = pending();
    let retry = ProposalId(2);
    assert_eq!(
        book.port(&policy, McpClient, retry, 11, 100)
            .propose(candidate.action.clone()),
        Err(Error::ScopeBusy)
    );
    book.reject(&challenge, 12).unwrap();
    assert_eq!(book.drain_events().last().unwrap().state, State::Rejected);
    assert!(book.approve(&challenge, 12).is_err());
    assert!(book.reject(&challenge, 12).is_err());
    for (source, now) in [(LocalMind, 12), (TopBrain, 13), (McpClient, 31)] {
        assert_eq!(
            book.port(&policy, source, retry, now, 100)
                .propose(candidate.action.clone()),
            Err(Error::CoolingDown)
        );
    }
    book.port(&policy, TopBrain, ProposalId(3), 31, 100)
        .propose(pair("demo", "view"))
        .unwrap();
    book.port(&policy, McpClient, retry, 32, 100)
        .propose(candidate.action)
        .unwrap();
    assert!(matches!(
        book.request_confirmation(retry, NONCE, 32),
        Err(Error::ReusedNonce)
    ));
}

#[test]
fn invalid_transitions_never_create_authority() {
    let (mut book, policy) = proposed();
    let (_, _, challenge, candidate) = pending();
    assert!(book.approve(&challenge, 10).is_err());
    assert!(book.reject(&challenge, 10).is_err());
    let actual = book.request_confirmation(ID, NonZeroU128::MIN, 11).unwrap();
    assert!(book.request_confirmation(ID, NONCE, 11).is_err());
    assert!(matches!(
        book.approve(&challenge, 11),
        Err(Error::BindingMismatch)
    ));
    assert_eq!(book.reject(&challenge, 11), Err(Error::BindingMismatch));
    let forged = Approval(challenge);
    assert_eq!(
        book.consume(&forged, &candidate, &policy, 11),
        Err(Error::InvalidTransition)
    );
    let valid = book.approve(&actual, 12).unwrap();
    assert!(book.approve(&actual, 12).is_err());
    assert!(book.reject(&actual, 12).is_err());
    assert_eq!(
        book.consume(&forged, &candidate, &policy, 12),
        Err(Error::BindingMismatch)
    );
    assert_eq!(book.drain_events().len(), 3);
    book.consume(&valid, &candidate, &policy, 12).unwrap();
}

#[test]
fn registry_rejects_invalid_ids_duplicates_and_unlisted_combinations() {
    for bad in [
        "",
        "Demo",
        "a b",
        "a.b",
        "../root",
        "c:\\dir",
        "a;cmd",
        "cmd /c",
        "x\0y",
        "é",
        &"x".repeat(65),
    ] {
        assert_eq!(OpenWorkspace::new(bad, "edit"), Err(Error::InvalidId));
        assert_eq!(OpenWorkspace::new("demo", bad), Err(Error::InvalidId));
    }
    let mut registry = Registry::default();
    registry.register(pair("demo", "edit")).unwrap();
    assert_eq!(
        registry.register(pair("demo", "edit")),
        Err(Error::DuplicatePair)
    );
    let (mut book, policy) = setup();
    assert_eq!(
        book.port(&policy, LocalMind, ID, 10, 100)
            .propose(pair("other", "view")),
        Err(Error::Unregistered)
    );
}

#[test]
fn policy_required_at_admission_and_consumption() {
    let (mut book, _) = setup();
    assert_eq!(
        book.port(&Policy::default(), McpClient, ID, 10, 100)
            .propose(pair("demo", "edit")),
        Err(Error::Denied)
    );
    let (mut book, mut policy, challenge, candidate) = pending();
    let approval = book.approve(&challenge, 12).unwrap();
    policy.allowed_action_kinds.clear();
    assert_eq!(
        book.consume(&approval, &candidate, &policy, 13),
        Err(Error::Denied)
    );
    assert_eq!(book.drain_events().len(), 3);
}

#[test]
fn invalid_times_and_overflow_fail_closed() {
    assert!(matches!(
        ApprovalBook::new(Registry::default(), 0),
        Err(Error::InvalidTime)
    ));
    let (mut book, policy) = setup();
    let max = TimestampMs::MAX;
    let action = pair("demo", "edit");
    assert_eq!(
        book.port(&policy, LocalMind, ID, 10, 10)
            .propose(action.clone()),
        Err(Error::InvalidTime)
    );
    book.port(&policy, LocalMind, ID, max - 3, max)
        .propose(action.clone())
        .unwrap();
    let challenge = book.request_confirmation(ID, NONCE, max - 3).unwrap();
    book.reject(&challenge, max - 2).unwrap();
    assert_eq!(
        book.port(&policy, LocalMind, ProposalId(2), max - 1, max)
            .propose(action),
        Err(Error::CoolingDown)
    );
}

struct Database(std::path::PathBuf);

impl Database {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cs-approvals-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> std::path::PathBuf {
        self.0.join("ledger")
    }

    fn open(&self) -> ApprovalBook {
        ApprovalBook::open(self.path(), setup().0.registry, 20).unwrap()
    }

    fn pending(&self) -> (Challenge, ActionProposal, Policy) {
        let policy = setup().1;
        self.open()
            .port(&policy, LocalMind, ID, 10, 100)
            .propose(pair("demo", "edit"))
            .unwrap();
        let book = &mut self.open();
        let challenge = book.request_confirmation(ID, NONCE, 11).unwrap();
        let candidate = book.pending(&challenge).unwrap().clone();
        (challenge, candidate, policy)
    }

    fn approved(&self) -> (Approval, ActionProposal, Policy) {
        let (challenge, candidate, policy) = self.pending();
        let approval = self.open().approve(&challenge, 12).unwrap();
        (approval, candidate, policy)
    }

    fn states(&self) -> Vec<State> {
        self.open()
            .ledger
            .records()
            .unwrap()
            .iter()
            .map(|row| event(row).state)
            .collect()
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn reopen_recovers_exact_grant_and_burns_id_and_nonce() {
    let db = Database::new();
    let (_, candidate, policy) = db.approved();
    let mut book = db.open();
    assert!(matches!(
        book.recover_approval(&candidate, NonZeroU128::MIN, 13),
        Err(Error::BindingMismatch)
    ));
    let mut changed = candidate.clone();
    changed.expires_at_ms += 1;
    assert!(matches!(
        book.recover_approval(&changed, NONCE, 13),
        Err(Error::BindingMismatch)
    ));
    let approval = book.recover_approval(&candidate, NONCE, 99).unwrap();
    assert_eq!(
        book.consume(&approval, &candidate, &Policy::default(), 99),
        Err(Error::Denied)
    );
    book.consume(&approval, &candidate, &policy, 99).unwrap();
    drop(book);
    assert_eq!(
        db.open().consume(&approval, &candidate, &policy, 99),
        Err(Error::InvalidTransition)
    );
    assert_eq!(
        db.states(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Consumed
        ]
    );
    assert_eq!(
        db.open()
            .port(&policy, TopBrain, ID, 99, 110)
            .propose(candidate.action.clone()),
        Err(Error::DuplicateProposal)
    );
    let next = ProposalId(u128::MAX);
    db.open()
        .port(&policy, TopBrain, next, 99, 110)
        .propose(candidate.action)
        .unwrap();
    assert!(matches!(
        db.open().request_confirmation(next, NONCE, 99),
        Err(Error::ReusedNonce)
    ));
}

#[test]
fn expiry_on_failed_recovery_and_clock_survive_reopen() {
    let db = Database::new();
    let (approval, candidate, policy) = db.approved();
    db.open().advance(90).unwrap();
    assert_eq!(db.open().advance(89), Err(Error::ClockRollback));
    assert!(matches!(
        db.open().recover_approval(&candidate, NONCE, 100),
        Err(Error::InvalidTransition)
    ));
    assert_eq!(
        db.open().consume(&approval, &candidate, &policy, 99),
        Err(Error::ClockRollback)
    );
    assert_eq!(
        db.open().consume(&approval, &candidate, &policy, 101),
        Err(Error::InvalidTransition)
    );
    assert_eq!(
        db.states(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Expired
        ]
    );
}

#[test]
fn rejection_deadline_survives_changed_cooldown_and_source() {
    let db = Database::new();
    let (challenge, candidate, policy) = db.pending();
    db.open().reject(&challenge, 12).unwrap();
    assert_eq!(
        db.states(),
        [State::Proposed, State::Pending, State::Rejected]
    );
    let mut book = ApprovalBook::open(db.path(), setup().0.registry, 1).unwrap();
    assert_eq!(
        book.port(&policy, McpClient, ProposalId(2), 31, 100)
            .propose(candidate.action.clone()),
        Err(Error::CoolingDown)
    );
    book.port(&policy, McpClient, ProposalId(3), 31, 100)
        .propose(pair("demo", "view"))
        .unwrap();
    drop(book);
    db.open()
        .port(&policy, TopBrain, ProposalId(2), 32, 100)
        .propose(candidate.action)
        .unwrap();
}

#[test]
fn two_live_connections_race_for_one_consumption() {
    let db = Database::new();
    let (approval, candidate, policy) = db.approved();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|threads| {
        let race = |mut book: ApprovalBook| {
            barrier.wait();
            book.consume(&approval, &candidate, &policy, 13)
        };
        let first = db.open();
        let second = db.open();
        let one = threads.spawn(move || race(first));
        let two = race(second);
        let outcomes = [one.join().unwrap(), two];
        assert!(outcomes.contains(&Ok(())));
        assert!(outcomes.contains(&Err(Error::InvalidTransition)));
    });
    assert_eq!(
        db.states(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Consumed
        ]
    );
}

#[test]
fn lost_consume_reply_after_process_exit_is_terminal() {
    const CHILD: &str = "CS_TEST_APPROVAL_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = std::mem::ManuallyDrop::new(Database(path.into()));
        let (approval, candidate, policy) = db.approved();
        let mut book = db.open();
        book.consume(&approval, &candidate, &policy, 13).unwrap();
        // Exit without delivering a reply or running SQLite destructors.
        std::process::exit(42);
    }
    let db = Database::new();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::lost_consume_reply_after_process_exit_is_terminal",
        ])
        .env(CHILD, &db.0)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    let (_, _, _, candidate) = pending();
    assert!(matches!(
        db.open().recover_approval(&candidate, NONCE, 13),
        Err(Error::InvalidTransition)
    ));
    assert_eq!(
        db.states(),
        [
            State::Proposed,
            State::Pending,
            State::Approved,
            State::Consumed
        ]
    );
}
