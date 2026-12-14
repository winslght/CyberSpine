use std::time::{SystemTime, UNIX_EPOCH};

use cyberspine_ipc::windows::{Client, read_ui_token, resident_image_verifier};
use cyberspine_ipc::{
    DailyCountsBucket, DismissalActionKind, DismissalRejectReason, DismissalReply,
    DismissalRequest, EpisodeKind, PendingProposalCountBucket, ResidentState, ReviewExpiryBucket,
    Role, daily_focus_input,
};
use cyberspine_ui::confirmation::ActionKind;
use cyberspine_ui::confirmation::card::feed::{
    ReviewDismissal, ReviewFeedItem, ReviewItemId, ReviewRemainingBucket,
};
use cyberspine_ui::daily_focus::{DailyFocusCountBucket, DailyFocusCountsInput};
use cyberspine_ui::resident_status::{
    LastEpisodeKind, PendingProposalBucket, ResidentState as UiResidentState, ResidentStatusInput,
};
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::status_window::StatusWindowInput;

fn ui_client() -> Option<Client> {
    // Rediscover for each request so a resident restart can rotate the token.
    let token = read_ui_token().ok()?;
    // The host and resident are installed together in a trusted directory.
    let image = std::env::current_exe()
        .ok()?
        .with_file_name("cyberspine.exe");
    let verify = resident_image_verifier(image).ok()?;
    Some(Client::open_pipe(Role::Ui, token, verify))
}

pub(crate) fn dismiss(item: ReviewDismissal) -> DismissalStatus {
    let timestamp_ms = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(before_epoch) => -(before_epoch.duration().as_millis() as i64),
    };
    let request = DismissalRequest {
        proposal_id: item.id.0,
        action_kind: match item.kind {
            ActionKind::OpenWorkspace => DismissalActionKind::OpenWorkspace,
        },
        timestamp_ms,
    };
    match ui_client().and_then(|client| client.dismiss(request)) {
        Some(DismissalReply::Ack) => DismissalStatus::Acknowledged,
        Some(DismissalReply::Rejected(DismissalRejectReason::Denied)) => DismissalStatus::Denied,
        Some(DismissalReply::Rejected(DismissalRejectReason::Unavailable)) => {
            DismissalStatus::Unavailable
        }
        None => DismissalStatus::NotDelivered,
    }
}

pub(crate) fn read_status() -> StatusWindowInput {
    let Some(client) = ui_client() else {
        return StatusWindowInput::default();
    };
    let resident = client.ui_resident_status();
    let situation = resident.as_ref().and_then(|status| status.situation);
    let escalation_draft = resident.as_ref().and_then(|status| status.escalation_draft);
    let status = resident.map(|status| ResidentStatusInput {
        perception_freshness: status.perception_freshness,
        draft_absence_reason: status.draft_absence_reason,
        daily_counts: daily_counts_input(status.daily_counts),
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
    });
    let reviews = client.pending_reviews().map(|items| {
        items
            .into_iter()
            .map(|item| ReviewFeedItem {
                id: ReviewItemId(item.proposal_id),
                kind: Some(match item.action_kind {
                    DismissalActionKind::OpenWorkspace => ActionKind::OpenWorkspace,
                }),
                remaining: match item.expiry_bucket {
                    ReviewExpiryBucket::OneMinuteOrLess => ReviewRemainingBucket::OneMinuteOrLess,
                    ReviewExpiryBucket::OverOneMinute => ReviewRemainingBucket::OverOneMinute,
                },
            })
            .collect()
    });
    let daily_focus = client.daily_focus().map(daily_focus_input);
    StatusWindowInput {
        status,
        situation,
        escalation_draft,
        reviews,
        daily_focus,
    }
}

fn daily_counts_input(bucket: DailyCountsBucket) -> DailyFocusCountsInput {
    match bucket {
        DailyCountsBucket::Unknown {} => DailyFocusCountsInput::Unknown,
        DailyCountsBucket::NoData {} => DailyFocusCountsInput::NoData,
        DailyCountsBucket::Counts {
            rounds,
            quiet,
            escalated,
        } => {
            let (Some(sensed), Some(quiet), Some(escalated)) = (
                DailyFocusCountBucket::from_count_and_cap(rounds.count(), rounds.is_capped()),
                DailyFocusCountBucket::from_count_and_cap(quiet.count(), quiet.is_capped()),
                DailyFocusCountBucket::from_count_and_cap(escalated.count(), escalated.is_capped()),
            ) else {
                return DailyFocusCountsInput::Unknown;
            };
            DailyFocusCountsInput::Recorded {
                sensed,
                quiet,
                escalated,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_ipc::DailyCount;
    use cyberspine_ui::daily_focus::daily_focus_counts_line;

    #[test]
    fn maps_unknown_and_no_data_without_inventing_counts() {
        assert_eq!(
            daily_counts_input(DailyCountsBucket::default()),
            DailyFocusCountsInput::Unknown
        );
        assert_eq!(
            daily_counts_input(DailyCountsBucket::NoData {}),
            DailyFocusCountsInput::NoData
        );
    }

    #[test]
    fn maps_all_three_counts_and_their_caps_independently() {
        for (counts, expected) in [
            ([99, 98, 0], "今天记录到感知99+轮、安静98次、升级0次。"),
            ([0, 99, 98], "今天记录到感知0轮、安静99+次、升级98次。"),
            ([98, 0, 99], "今天记录到感知98轮、安静0次、升级99+次。"),
        ] {
            let [rounds, quiet, escalated] =
                counts.map(|count| DailyCount::from_capped_count(count).unwrap());
            let input = daily_counts_input(DailyCountsBucket::Counts {
                rounds,
                quiet,
                escalated,
            });
            assert_eq!(daily_focus_counts_line(input).text, expected);
        }
    }
}
