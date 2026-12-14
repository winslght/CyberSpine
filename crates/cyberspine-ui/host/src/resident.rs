use std::time::{SystemTime, UNIX_EPOCH};

use cyberspine_ipc::windows::{Client, read_ui_token, resident_image_verifier};
use cyberspine_ipc::{
    DailyCount, DailyCountsBucket, DismissalActionKind, DismissalRejectReason, DismissalReply,
    DismissalRequest, EpisodeKind, PendingProposalCountBucket, ResidentState, ReviewExpiryBucket,
    Role, WeeklyCountsBucket, daily_focus_input,
};
use cyberspine_ui::confirmation::ActionKind;
use cyberspine_ui::confirmation::card::feed::{
    ReviewDismissal, ReviewFeedItem, ReviewItemId, ReviewRemainingBucket,
};
use cyberspine_ui::daily_focus::DailyFocusCountsInput;
use cyberspine_ui::resident_status::{
    LastEpisodeKind, PendingProposalBucket, ResidentState as UiResidentState, ResidentStatusInput,
};
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::status_window::StatusWindowInput;
use cyberspine_ui::weekly_focus::{FocusCountBucket, RecordedDays, WeeklyFocusCountsInput};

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
        weekly_counts: weekly_counts_input(status.weekly_counts),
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
    let screen = client.screen_status();
    let probe_confirmed = status.is_none()
        && reviews.is_none()
        && daily_focus.is_none()
        && screen.is_none()
        && client.probe();
    StatusWindowInput {
        probe_confirmed,
        status,
        situation,
        escalation_draft,
        reviews,
        daily_focus,
        screen,
    }
}

fn focus_count_bucket(count: DailyCount) -> Option<FocusCountBucket> {
    FocusCountBucket::from_count_and_cap(count.count(), count.is_capped())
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
                focus_count_bucket(rounds),
                focus_count_bucket(quiet),
                focus_count_bucket(escalated),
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

fn weekly_counts_input(bucket: WeeklyCountsBucket) -> WeeklyFocusCountsInput {
    match bucket {
        WeeklyCountsBucket::Unknown {} => WeeklyFocusCountsInput::Unknown,
        WeeklyCountsBucket::NoData {} => WeeklyFocusCountsInput::NoData,
        WeeklyCountsBucket::Counts(week) => {
            let (Some(days), Some(sensed), Some(quiet), Some(escalated)) = (
                RecordedDays::new(week.recorded_days()),
                focus_count_bucket(week.rounds()),
                focus_count_bucket(week.quiet()),
                focus_count_bucket(week.escalated()),
            ) else {
                return WeeklyFocusCountsInput::Unknown;
            };
            WeeklyFocusCountsInput::Recorded {
                days,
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
    use cyberspine_ipc::WeeklyDayCounts;
    use cyberspine_ui::daily_focus::daily_focus_counts_line;
    use cyberspine_ui::weekly_focus::weekly_focus_counts_line;

    #[test]
    fn maps_weekly_unknown_and_no_data_without_inventing_counts() {
        assert_eq!(
            weekly_counts_input(WeeklyCountsBucket::default()),
            WeeklyFocusCountsInput::Unknown
        );
        assert_eq!(
            weekly_counts_input(WeeklyCountsBucket::NoData {}),
            WeeklyFocusCountsInput::NoData
        );
    }

    #[test]
    fn passes_weekly_totals_and_recorded_days_through() {
        let mut days = [WeeklyDayCounts::NoData {}; 7];
        for (index, counts) in [(0, [98, 0, 3]), (6, [1, 0, 0])] {
            let [rounds, quiet, escalated] =
                counts.map(|count| DailyCount::from_capped_count(count).unwrap());
            days[index] = WeeklyDayCounts::Counts {
                rounds,
                quiet,
                escalated,
            };
        }
        let input = weekly_counts_input(WeeklyCountsBucket::from_days(days));
        assert_eq!(
            weekly_focus_counts_line(input).text,
            "近七日记录到感知99+轮、安静0次、升级3次（有记录 2 天）。"
        );
    }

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
