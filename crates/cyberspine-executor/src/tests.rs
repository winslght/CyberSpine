use super::*;
use cyberspine_actions::{IdentityDigests, ProposalId, Registry, Source};
use std::num::NonZeroU128;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct RecordingOpener {
    calls: Vec<PathBuf>,
    error: Option<OpenError>,
}

impl Opener for RecordingOpener {
    fn open(&mut self, directory: &Path) -> Result<(), OpenError> {
        self.calls.push(directory.to_owned());
        self.error.map_or(Ok(()), Err)
    }
}

struct Case {
    base: PathBuf,
    book: ApprovalBook,
    snapshot: ActionProposal,
    policy: Policy,
    executor: Executor<RecordingOpener>,
}

impl Drop for Case {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.base).unwrap();
    }
}

const NONCE: NonZeroU128 = NonZeroU128::MIN;
const DIGESTS: IdentityDigests = IdentityDigests {
    target: [1; 32],
    opener: [2; 32],
};

fn setup(target: &str) -> (Case, Approval) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let base = std::env::temp_dir().join(format!(
        "private-path-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&base).unwrap();
    for dir in ["root", "root/project", "root-other"] {
        std::fs::create_dir(base.join(dir)).unwrap();
    }
    let action = OpenWorkspace::new("private-workspace", "private-opener").unwrap();
    let executor = Executor::register(
        action.clone(),
        &base.join(target),
        &[base.join("root")],
        RecordingOpener::default(),
    )
    .unwrap();
    let mut registry = Registry::new(1);
    registry.register(action.clone(), DIGESTS).unwrap();
    registry
        .register(
            OpenWorkspace::new("private-workspace", "other").unwrap(),
            DIGESTS,
        )
        .unwrap();
    let mut book = ApprovalBook::new(registry, 100).unwrap();
    let mut policy = Policy::default();
    policy
        .approved_workspaces
        .insert(action.workspace_id.as_str().to_owned());
    let id = ProposalId(1);
    book.port(&policy, Source::LocalMind, id, 1, 10)
        .propose(action)
        .unwrap();
    let challenge = book.request_confirmation(id, NONCE, 2).unwrap();
    let snapshot = book.pending(&challenge).unwrap().clone();
    let approval = book.approve(&challenge, 3).unwrap();
    (
        Case {
            base,
            book,
            snapshot,
            policy,
            executor,
        },
        approval,
    )
}

impl Case {
    fn attempt(
        &mut self,
        approval: Approval,
        now: i64,
        expected: Result<(), Refusal>,
    ) -> ExecutionReceipt {
        let (result, receipt) = self.executor.execute_with_receipt(
            &mut self.book,
            approval,
            &self.snapshot,
            &self.policy,
            now,
        );
        assert_eq!(result, expected);
        let records = self.executor.drain_audit();
        assert_eq!(
            records,
            [AuditRecord {
                action_kind: "open_workspace",
                outcome: expected,
                target_digest: hex_digest(b"workspace/v1\0private-workspace\0private-opener"),
            }]
        );
        assert!(!format!("{records:?}").contains("private-"));
        assert!(!format!("{receipt:?}").contains("private-"));
        assert!(!receipt.reversible());
        assert_eq!(UndoIntent::from_receipt(&receipt), None);
        receipt
    }

    fn second_handle(&mut self) -> Approval {
        self.book
            .recover_approval(&self.snapshot, NONCE, 4)
            .unwrap()
    }
}

#[test]
fn opens_canonical_directory_once_even_with_recovered_handle() {
    let (mut case, approval) = setup("root/project");
    let replay = case.second_handle();
    let accepted = case.attempt(approval, 5, Ok(()));
    assert_eq!(accepted.action_kind(), ActionKindCode::OpenWorkspace);
    assert_eq!(accepted.outcome(), OutcomeCode::DispatchAccepted);
    assert_eq!(accepted.reversibility(), Reversibility::NotReversible);
    let refused = case.attempt(replay, 6, Err(Refusal::Authorization));
    assert_eq!(refused.outcome(), OutcomeCode::Refused);
    assert_eq!(refused.reversibility(), Reversibility::NotReversible);
    assert_eq!(
        case.executor.opener.calls,
        [case.base.join("root/project").canonicalize().unwrap()]
    );
}

#[test]
fn exclusive_expiry() {
    let (mut case, approval) = setup("root");
    case.attempt(approval, 10, Err(Refusal::Authorization));
    assert!(case.executor.opener.calls.is_empty());
}

#[test]
fn changed_policy() {
    let (mut case, approval) = setup("root");
    case.policy.approved_workspaces.clear();
    case.attempt(approval, 4, Err(Refusal::Authorization));
    assert!(case.executor.opener.calls.is_empty());
}

#[test]
fn wrong_registration() {
    let (mut case, approval) = setup("root");
    case.executor.pair = OpenWorkspace::new("private-workspace", "other").unwrap();
    case.attempt(approval, 4, Err(Refusal::WrongTarget));
    assert!(case.executor.opener.calls.is_empty());
}

#[test]
fn candidate_must_match_token_even_when_registration_matches_candidate() {
    let (mut case, approval) = setup("root");
    case.snapshot.expires_at_ms += 1;
    case.attempt(approval, 4, Err(Refusal::Authorization));
    assert!(case.executor.opener.calls.is_empty());
}

#[test]
fn sibling_with_shared_prefix_is_outside() {
    let (mut case, approval) = setup("root-other");
    case.attempt(approval, 4, Err(Refusal::OutsideRoots));
    assert!(case.executor.opener.calls.is_empty());
}

#[cfg(unix)]
#[test]
fn symlink_substitution_after_confirmation() {
    for (destination, refusal) in [
        ("root-other", Refusal::OutsideRoots),
        ("root", Refusal::WrongTarget),
    ] {
        let (mut case, approval) = setup("root/project");
        let project = case.base.join("root/project");
        std::fs::remove_dir(&project).unwrap();
        std::os::unix::fs::symlink(case.base.join(destination), project).unwrap();
        case.attempt(approval, 4, Err(refusal));
        assert!(case.executor.opener.calls.is_empty());
    }
}

#[test]
fn opener_failure_still_spends_grant() {
    let (mut case, approval) = setup("root");
    let replay = case.second_handle();
    case.executor.opener.error = Some(OpenError::DispatchFailed);
    let failed = case.attempt(approval, 5, Err(Refusal::Opener(OpenError::DispatchFailed)));
    assert_eq!(failed.outcome(), OutcomeCode::DispatchFailed);
    assert_eq!(failed.reversibility(), Reversibility::Unknown);
    case.attempt(replay, 6, Err(Refusal::Authorization));
    assert_eq!(case.executor.opener.calls.len(), 1);
}

#[test]
fn receipt_time_uses_floor_minutes() {
    for (now, bucket) in [(-60_001, -2), (-1, -1), (0, 0), (59_999, 0), (60_000, 1)] {
        let receipt = ExecutionReceipt::open_workspace(now, Err(Refusal::Authorization));
        assert_eq!(receipt.minute_bucket(), bucket);
    }
}

#[test]
fn token_cannot_authorize_another_registered_opener() {
    let (mut case, approval) = setup("root");
    case.snapshot.action = OpenWorkspace::new("private-workspace", "other").unwrap();
    let mut other = Executor::register(
        case.snapshot.action.clone(),
        &case.base.join("root"),
        &[case.base.join("root")],
        RecordingOpener::default(),
    )
    .unwrap();
    let result = other.execute(&mut case.book, approval, &case.snapshot, &case.policy, 4);
    assert_eq!(result, Err(Refusal::Authorization));
    assert!(other.opener.calls.is_empty());
    assert_eq!(
        other.drain_audit(),
        [AuditRecord {
            action_kind: "open_workspace",
            outcome: result,
            target_digest: hex_digest(b"workspace/v1\0private-workspace\0other"),
        }]
    );
}

#[test]
fn disappeared_target_produces_no_io_diagnostics() {
    let (mut case, approval) = setup("root/project");
    std::fs::remove_dir(case.base.join("root/project")).unwrap();
    case.attempt(approval, 4, Err(Refusal::InvalidDirectory));
    assert!(case.executor.opener.calls.is_empty());
}
