use cyberspine_ipc::windows::{Client, read_ui_token, resident_image_verifier};
use cyberspine_ipc::{EpisodeKind, PendingProposalCountBucket, ResidentState, Role};
use cyberspine_ui::resident_status::{
    LastEpisodeKind, PendingProposalBucket, ResidentState as UiResidentState, ResidentStatusInput,
};

pub(crate) fn read_status() -> Option<ResidentStatusInput> {
    // Rediscover on every poll so a resident restart can rotate the token.
    let token = read_ui_token().ok()?;
    // The host and resident are installed together in a trusted directory.
    let image = std::env::current_exe()
        .ok()?
        .with_file_name("cyberspine.exe");
    let verify = resident_image_verifier(image).ok()?;
    let status = Client::open_pipe(Role::Ui, token, verify).coarse_resident_status()?;

    Some(ResidentStatusInput {
        state: match status.state {
            ResidentState::Running => UiResidentState::Running,
            ResidentState::Paused => UiResidentState::Paused,
        },
        pending_proposals: match status.pending_proposal_count_bucket {
            PendingProposalCountBucket::Zero => PendingProposalBucket::Zero,
            PendingProposalCountBucket::One => PendingProposalBucket::One,
            PendingProposalCountBucket::TwoOrMore => PendingProposalBucket::TwoOrMore,
        },
        last_episode: match status.last_episode_kind {
            Some(EpisodeKind::Fact) => LastEpisodeKind::Fact,
            Some(EpisodeKind::Hypothesis) => LastEpisodeKind::Hypothesis,
            Some(EpisodeKind::Proposal) => LastEpisodeKind::Proposal,
            Some(EpisodeKind::Approval) => LastEpisodeKind::Approval,
            Some(EpisodeKind::ActionResult) => LastEpisodeKind::ActionResult,
            None => LastEpisodeKind::None,
        },
    })
}
