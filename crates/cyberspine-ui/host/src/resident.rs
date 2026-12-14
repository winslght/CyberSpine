use std::time::{SystemTime, UNIX_EPOCH};

use cyberspine_ipc::windows::{Client, read_ui_token, resident_image_verifier};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, DailyCount, DailyCountsBucket, DismissalActionKind,
    DismissalRejectReason, DismissalReply, DismissalRequest, EpisodeKind, ExecutionFailure,
    JudgementOutcome, JudgementRound, LocalVerdict, PendingProposalCountBucket, ResidentState,
    ReviewExpiryBucket, Role, WeeklyCountsBucket, daily_focus_input,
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
use cyberspine_ui::status_window::{ActionReceiptLine, StatusWindowInput};
use cyberspine_ui::weekly_focus::{FocusCountBucket, RecordedDays, WeeklyFocusCountsInput};
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::FileTimeToSystemTime,
};

fn ui_client() -> Option<Client> {
    // Rediscover for each request so a resident restart can rotate the token.
    let token = read_ui_token().ok()?;
    // The host and resident are installed together in a trusted directory.
    let image = super::sibling_resident(&std::env::current_exe().ok()?);
    let verify = resident_image_verifier(image).ok()?;
    Some(Client::open_pipe(Role::Ui, token, verify))
}

pub(crate) fn decline(item: ReviewDismissal, rejection: bool) -> DismissalStatus {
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
    let reply = ui_client().and_then(|client| {
        if rejection {
            client.reject_review(request)
        } else {
            client.dismiss(request)
        }
    });
    match reply {
        Some(DismissalReply::Ack) => DismissalStatus::Acknowledged,
        Some(DismissalReply::Rejected(DismissalRejectReason::Denied)) => DismissalStatus::Denied,
        Some(DismissalReply::Rejected(DismissalRejectReason::Unavailable)) => {
            DismissalStatus::Unavailable
        }
        None => DismissalStatus::NotDelivered,
    }
}

pub(crate) fn approve(id: ReviewItemId) -> &'static str {
    match ui_client().and_then(|client| client.approve(id.0)) {
        Some(Ok(receipt)) => receipt_outcome(receipt),
        Some(Err(ApprovalFailure::UnknownProposal)) => "批准失败，常驻服务找不到此提案。",
        Some(Err(ApprovalFailure::ExpiredProposal)) => "批准失败，此提案已过期。",
        Some(Err(ApprovalFailure::ClosedProposal)) => "批准失败，此提案已关闭。",
        Some(Err(ApprovalFailure::Blocked)) => "批准受阻，请检查工作区登记和常驻状态。",
        Some(Err(ApprovalFailure::Unavailable)) => "常驻服务暂时无法处理批准。",
        Some(Err(ApprovalFailure::ReceiptUnavailable)) => "当前无法写入执行回执，请刷新查看。",
        None => "未收到批准回复，请刷新查看执行回执。",
    }
}

fn receipt_outcome(receipt: ActionReceipt) -> &'static str {
    match receipt.result {
        Ok(()) => "资源管理器已接受打开请求。",
        Err(ExecutionFailure::DirectoryMissing) => "打开失败，已登记目录不存在。",
        Err(ExecutionFailure::IdentityChanged) => "打开失败，已登记目录的身份已变化。",
        Err(ExecutionFailure::DirectoryUnavailable) => "打开失败，无法验证已登记目录。",
        Err(ExecutionFailure::AuthorizationFailed) => "打开失败，执行授权未通过。",
        Err(ExecutionFailure::ApprovalExpired) => "打开失败，批准在执行前已过期。",
        Err(ExecutionFailure::OpenFailed) => "打开失败，Windows 返回了错误。",
        Err(ExecutionFailure::PlatformUnavailable) => "当前平台无法在资源管理器中打开目录。",
    }
}

pub(crate) fn reference(id: u128) -> String {
    format!("{:08}", id % 100_000_000)
}

fn judgement_line(round: JudgementRound) -> String {
    use JudgementOutcome::*;
    let local = match round.local {
        LocalVerdict::Pending => "未完成",
        LocalVerdict::NotRun => "未调用",
        LocalVerdict::Failed => "判断失败",
        LocalVerdict::Quiet => "保持安静",
        LocalVerdict::Escalate => "升级",
    };
    let top = match round.top_called {
        Some(true) => "已调用",
        Some(false) => "未调用",
        None => "未知",
    };
    let outcome = match round.outcome {
        Interrupted => "本轮尚未完成或已中断",
        ContextBlocked => "当前条件不允许继续",
        NotConfigured => "DeepSeek 尚未配置",
        TimedOut => "DeepSeek 响应超时",
        Offline => "网络不可用",
        ProviderUnavailable => "DeepSeek 暂不可用",
        InvalidAdvice => "DeepSeek 返回了无效建议",
        Quiet => "无需打扰用户",
        NoActionAdvised => "顶层未建议打开工作区",
        ReviewAdvised => "顶层建议确认是否打开工作区",
        CardPending => "已发出打开工作区的确认请求",
        CardUnavailable => "无法创建工作区确认请求",
        Superseded => "本轮已取消",
    };
    format!(
        "{} · 前台切换 · 本地席位{} · 云端顶层{} · {} · 编号 {}",
        receipt_time(round.at_ms).unwrap_or_else(|| "时间不可用".into()),
        local,
        top,
        outcome,
        reference(round.id),
    )
}

fn receipt_time(unix_ms: i64) -> Option<String> {
    const UNIX_EPOCH_IN_FILETIME_MS: i64 = 11_644_473_600_000;
    let ticks = u64::try_from(unix_ms.checked_add(UNIX_EPOCH_IN_FILETIME_MS)?)
        .ok()?
        .checked_mul(10_000)?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: Both pointers refer to initialized structures with valid lifetimes.
    unsafe { FileTimeToSystemTime(&file_time, &mut utc) }.ok()?;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond,
    ))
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
                approve_enabled: item.approve_enabled,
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
    let action_receipts = client.recent_action_receipts().map(|receipts| {
        receipts
            .into_iter()
            .map(|receipt| ActionReceiptLine {
                proposal_id: receipt.proposal_id,
                action: match receipt.action_kind {
                    DismissalActionKind::OpenWorkspace => ActionKind::OpenWorkspace,
                },
                time: receipt_time(receipt.at_ms).unwrap_or_else(|| "时间不可用".into()),
                outcome: receipt_outcome(receipt),
            })
            .collect()
    });
    let judgements = client
        .recent_judgements()
        .map(|rounds| rounds.into_iter().map(judgement_line).collect());
    let daily_focus = client.daily_focus().map(daily_focus_input);
    let screen = client.screen_status();
    let probe_confirmed = status.is_none()
        && reviews.is_none()
        && action_receipts.is_none()
        && judgements.is_none()
        && daily_focus.is_none()
        && screen.is_none()
        && client.probe();
    StatusWindowInput {
        probe_confirmed,
        status,
        situation,
        escalation_draft,
        reviews,
        action_receipts,
        judgements,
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
