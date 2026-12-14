use super::*;
use cyberspine_actions::{Challenge, IdentityDigests, ProposalId, Registry, Source};
use cyberspine_journal::episode::{Stage, StageState};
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

#[test]
fn workspace_opener_refuses_invalid_directories() {
    let (case, _) = setup("root/project");
    let missing = case.base.join("missing");
    let file = std::env::current_exe().unwrap();
    for path in [Path::new("relative"), &missing, &file] {
        assert_eq!(verified_directory(path), Err(OpenError::IdentityUnverified));
        #[cfg(windows)]
        assert_eq!(WindowsOpener.open(path), Err(OpenError::IdentityUnverified));
    }
}

#[cfg(not(windows))]
#[test]
fn non_windows_workspace_opener_refuses_an_existing_directory() {
    let directory = std::env::current_dir().unwrap();
    assert_eq!(
        WindowsOpener.open(&directory),
        Err(OpenError::PlatformUnavailable)
    );
}

#[test]
fn shell_dispatch_requires_a_result_greater_than_32() {
    for result in [-1, 0, 2, 5, 32] {
        assert_eq!(
            shell_dispatch_result(result),
            Err(OpenError::DispatchFailed)
        );
    }
    assert_eq!(shell_dispatch_result(33), Ok(()));
}

#[cfg(windows)]
#[test]
#[ignore = "opens a temporary workspace in the interactive Windows desktop"]
fn confirmed_windows_open_workspace_opens_explorer() {
    let (mut case, approval) = setup("root/project");
    let target = case.base.join("root/Explorer workspace");
    std::fs::rename(case.base.join("root/project"), &target).unwrap();
    let mut executor = Executor::register(
        case.snapshot.action.clone(),
        &target,
        &[case.base.join("root")],
        WindowsOpener,
    )
    .unwrap();
    let (outcome, receipt) =
        executor.execute_with_receipt(&mut case.book, approval, &case.snapshot, &case.policy, 5);
    assert_eq!(outcome, Ok(()));
    assert_eq!(receipt.outcome(), OutcomeCode::DispatchAccepted);

    println!(
        "Verify Explorer shows {} and then press Enter.",
        target.display()
    );
    std::io::stdin().read_line(&mut String::new()).unwrap();
}

fn setup(target: &str) -> (Case, Approval) {
    let (mut case, challenge) = setup_pending(target);
    let approval = case.book.approve(&challenge, 3).unwrap();
    (case, approval)
}

fn setup_pending(target: &str) -> (Case, Challenge) {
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
    (
        Case {
            base,
            book,
            snapshot,
            policy,
            executor,
        },
        challenge,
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

    fn episode_attempt(
        &mut self,
        approval: Approval,
        now_ms: i64,
        journal: &mut EpisodeJournal,
        id: EpisodeId,
    ) -> Result<Result<(), Refusal>, EpisodeExecutionError> {
        self.executor.execute_for_episode(
            &mut self.book,
            approval,
            &self.snapshot,
            &self.policy,
            EpisodeAttempt {
                journal,
                id,
                now_ms,
            },
        )
    }

    fn assert_episode_refusal(&mut self, approval: Approval, now_ms: i64) {
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        assert_eq!(
            self.episode_attempt(approval, now_ms, &mut journal, id),
            Ok(Err(Refusal::Authorization))
        );
        assert_eq!(limb_stage(&journal), limb_outcome(LimbOutcome::NotRun));
        assert!(self.executor.opener.calls.is_empty());
    }
}

fn limb_stage(journal: &EpisodeJournal) -> StageState {
    journal.rows().next_back().unwrap().stage(Stage::Executed)
}

fn limb_outcome(outcome: LimbOutcome) -> StageState {
    StageState::LimbOutcome {
        bucket: MinuteBucket::from_unix_ms(0),
        outcome,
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
    assert_eq!(accepted.outcome_line(), "已发出打开工作区的请求。");
    let refused = case.attempt(replay, 6, Err(Refusal::Authorization));
    assert_eq!(refused.outcome(), OutcomeCode::Refused);
    assert_eq!(refused.reversibility(), Reversibility::NotReversible);
    assert_eq!(refused.outcome_line(), "未打开工作区，确认未通过或已失效。");
    assert_eq!(
        case.executor.opener.calls,
        [case.base.join("root/project").canonicalize().unwrap()]
    );
}

#[test]
fn exclusive_expiry() {
    let (mut case, approval) = setup("root");
    case.assert_episode_refusal(approval, 10);
}

#[test]
fn changed_policy() {
    let (mut case, approval) = setup("root");
    case.policy.approved_workspaces.clear();
    case.assert_episode_refusal(approval, 4);
}

#[test]
fn wrong_registration() {
    let (mut case, approval) = setup("root");
    case.executor.pair = OpenWorkspace::new("private-workspace", "other").unwrap();
    let receipt = case.attempt(approval, 4, Err(Refusal::WrongTarget));
    assert_eq!(receipt.outcome_line(), "未打开工作区，目标不匹配。");
    assert!(case.executor.opener.calls.is_empty());
}

#[test]
fn candidate_must_match_token_even_when_registration_matches_candidate() {
    let (mut case, approval) = setup("root");
    case.snapshot.expires_at_ms += 1;
    case.assert_episode_refusal(approval, 4);
}

#[test]
fn pending_and_dismissed_proposals_refuse_a_matching_approval_from_another_book() {
    let (mut approved, approval) = setup("root");
    let (mut case, challenge) = setup_pending("root");
    assert_eq!(case.snapshot, approved.snapshot);

    case.assert_episode_refusal(approval, 4);

    case.book.dismiss(&challenge, 5).unwrap();
    case.assert_episode_refusal(approved.second_handle(), 6);
}

#[test]
fn authorization_receipts_report_only_what_the_executor_knows() {
    let (mut expired, approval) = setup("root");
    let expired_receipt = expired.attempt(approval, 10, Err(Refusal::Authorization));

    let (mut mismatched, approval) = setup("root");
    mismatched.snapshot.expires_at_ms += 1;
    let mismatched_receipt = mismatched.attempt(approval, 4, Err(Refusal::Authorization));

    let (_, approval) = setup("root");
    let (mut dismissed, challenge) = setup_pending("root");
    dismissed.book.dismiss(&challenge, 5).unwrap();
    let dismissed_receipt = dismissed.attempt(approval, 6, Err(Refusal::Authorization));

    for receipt in [expired_receipt, mismatched_receipt, dismissed_receipt] {
        assert_eq!(receipt.outcome(), OutcomeCode::Refused);
        assert_eq!(receipt.outcome_line(), "未打开工作区，确认未通过或已失效。");
    }
    for case in [expired, mismatched, dismissed] {
        assert!(case.executor.opener.calls.is_empty());
    }
}

#[test]
fn episode_records_one_canonical_open_and_a_refused_replay() {
    let (mut case, approval) = setup("root/project");
    let retry_same_episode = case.second_handle();
    let retry_other_episode = case.second_handle();
    let mut journal = EpisodeJournal::default();
    let id = journal.start().unwrap();
    assert_eq!(
        case.episode_attempt(approval, 5, &mut journal, id),
        Ok(Ok(()))
    );
    assert_eq!(limb_stage(&journal), limb_outcome(LimbOutcome::Completed));
    assert_eq!(
        journal.rows().next().unwrap().stage(Stage::Result),
        StageState::Unknown
    );

    assert_eq!(
        case.episode_attempt(retry_same_episode, 6, &mut journal, id),
        Err(EpisodeExecutionError::Journal {
            error: WriteError::ConflictingObservation,
            outcome: Err(Refusal::Authorization),
        })
    );
    assert_eq!(limb_stage(&journal), limb_outcome(LimbOutcome::Completed));

    let retry = journal.start().unwrap();
    assert_eq!(
        case.episode_attempt(retry_other_episode, 7, &mut journal, retry),
        Ok(Err(Refusal::Authorization))
    );
    assert_eq!(limb_stage(&journal), limb_outcome(LimbOutcome::NotRun));
    assert_eq!(
        case.executor.opener.calls,
        [case.base.join("root/project").canonicalize().unwrap()]
    );
}

#[test]
fn episode_distinguishes_dispatch_failure_from_an_unverified_opener() {
    for (error, disposition) in [
        (OpenError::DispatchFailed, LimbOutcome::Failed),
        (OpenError::IdentityUnverified, LimbOutcome::NotRun),
    ] {
        let (mut case, approval) = setup("root");
        case.executor.opener.error = Some(error);
        let mut journal = EpisodeJournal::default();
        let id = journal.start().unwrap();
        assert_eq!(
            case.episode_attempt(approval, 5, &mut journal, id),
            Ok(Err(Refusal::Opener(error)))
        );
        assert_eq!(limb_stage(&journal), limb_outcome(disposition));
        assert_eq!(case.executor.opener.calls.len(), 1);
    }
}

#[test]
fn invalid_episode_time_stops_before_dispatch() {
    let (mut case, approval) = setup("root");
    let mut journal = EpisodeJournal::default();
    let id = journal.start().unwrap();
    assert_eq!(
        case.episode_attempt(approval, -1, &mut journal, id),
        Err(EpisodeExecutionError::InvalidTime)
    );
    assert!(case.executor.opener.calls.is_empty());
    assert_eq!(limb_stage(&journal), StageState::Unknown);
}

#[test]
fn journal_error_preserves_an_accepted_dispatch() {
    let (mut case, approval) = setup("root");
    let mut journal = EpisodeJournal::default();
    let foreign_id = EpisodeJournal::default().start().unwrap();
    assert_eq!(
        case.episode_attempt(approval, 5, &mut journal, foreign_id),
        Err(EpisodeExecutionError::Journal {
            error: WriteError::UnknownEpisode,
            outcome: Ok(()),
        })
    );
    assert_eq!(case.executor.opener.calls.len(), 1);
    assert_eq!(journal.rows().count(), 0);
}

#[test]
fn sibling_with_shared_prefix_is_outside() {
    let (mut case, approval) = setup("root-other");
    let receipt = case.attempt(approval, 4, Err(Refusal::OutsideRoots));
    assert_eq!(receipt.outcome_line(), "未打开工作区，目录超出允许范围。");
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
    assert_eq!(
        failed.outcome_line(),
        "打开工作区失败，打开请求返回了错误。"
    );
    case.attempt(replay, 6, Err(Refusal::Authorization));
    assert_eq!(case.executor.opener.calls.len(), 1);
}

#[test]
fn identity_check_refusal_has_a_coarse_outcome_line() {
    let (mut case, approval) = setup("root");
    case.executor.opener.error = Some(OpenError::IdentityUnverified);
    let receipt = case.attempt(
        approval,
        5,
        Err(Refusal::Opener(OpenError::IdentityUnverified)),
    );
    assert_eq!(receipt.outcome(), OutcomeCode::Refused);
    assert_eq!(
        receipt.outcome_line(),
        "未打开工作区，打开前的身份验证未通过。"
    );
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
    let receipt = case.attempt(approval, 4, Err(Refusal::InvalidDirectory));
    assert_eq!(receipt.outcome_line(), "未打开工作区，目录不可用。");
    assert!(case.executor.opener.calls.is_empty());
}
