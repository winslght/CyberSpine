use std::time::{SystemTime, UNIX_EPOCH};

use cyberspine_ipc::today::{
    ActivityChangeKind, ActivityDistribution, ActivitySegment, OverviewActivity,
};
use cyberspine_ipc::windows::{Client, read_ui_token, resident_image_verifier};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, ControlState, DailyCount, DailyCountsBucket,
    DismissalActionKind, DismissalRejectReason, DismissalReply, DismissalRequest, EpisodeKind,
    ExecutionFailure, JudgementOutcome, JudgementRound, LocalVerdict, PendingProposalCountBucket,
    ResidentState, ReviewExpiryBucket, Role, WeeklyCountsBucket,
};
use cyberspine_ui::confirmation::ActionKind;
use cyberspine_ui::confirmation::card::feed::{
    ReviewDismissal, ReviewFeedItem, ReviewItemId, ReviewRemainingBucket,
};
use cyberspine_ui::daily_focus::DailyFocusCountsInput;
use cyberspine_ui::overview::{
    Activity, Change, ChangeTone, Distribution, Foreground, Overview, Period, Recording, Sensors,
    TimeKind, TimeRow,
};
use cyberspine_ui::resident_status::{
    LastEpisodeKind, PendingProposalBucket, ResidentState as UiResidentState, ResidentStatusInput,
};
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::situation::{SituationStatus, SituationView};
use cyberspine_ui::status_window::{ActionReceiptLine, StatusWindowInput};
use cyberspine_ui::weekly_focus::{FocusCountBucket, RecordedDays, WeeklyFocusCountsInput};
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::FileTimeToSystemTime,
};

pub(crate) fn ui_client() -> Option<Client> {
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
        Some(Err(ApprovalFailure::UnknownProposal)) => "批准失败，后台程序找不到这条建议。",
        Some(Err(ApprovalFailure::ExpiredProposal)) => "批准失败，这条建议已失效。",
        Some(Err(ApprovalFailure::ClosedProposal)) => "批准失败，这条建议已关闭。",
        Some(Err(ApprovalFailure::Blocked)) => "批准受阻，请检查工作区登记和后台程序状态。",
        Some(Err(ApprovalFailure::Unavailable)) => "后台程序暂时无法处理批准。",
        Some(Err(ApprovalFailure::ReceiptUnavailable)) => "当前无法写入操作结果，请刷新查看。",
        None => "未收到批准回复，请刷新查看操作结果。",
    }
}

fn receipt_outcome(receipt: ActionReceipt) -> &'static str {
    match receipt.result {
        Ok(()) => "资源管理器已接受打开请求。",
        Err(ExecutionFailure::DirectoryMissing) => "打开失败，已登记目录不存在。",
        Err(ExecutionFailure::IdentityChanged) => "打开失败，已登记目录的身份已变化。",
        Err(ExecutionFailure::DirectoryUnavailable) => "打开失败，无法验证已登记目录。",
        Err(ExecutionFailure::AuthorizationFailed) => "打开失败，执行授权未通过。",
        Err(ExecutionFailure::ApprovalExpired) => "打开失败，批准在执行前已失效。",
        Err(ExecutionFailure::OpenFailed) => "打开失败，Windows 返回了错误。",
        Err(ExecutionFailure::PlatformUnavailable) => "当前平台无法在资源管理器中打开目录。",
        Err(ExecutionFailure::Ignored) => "已忽略，没有打开文件夹。",
        Err(ExecutionFailure::TimedOut) => "确认超时，没有打开文件夹。",
    }
}

fn judgement_change(round: JudgementRound) -> Change {
    let failure = round.local == LocalVerdict::Failed
        || matches!(
            round.outcome,
            JudgementOutcome::Offline
                | JudgementOutcome::TimedOut
                | JudgementOutcome::ProviderUnavailable
                | JudgementOutcome::InvalidAdvice
                | JudgementOutcome::CardUnavailable
        );
    let inference = matches!(round.local, LocalVerdict::Quiet | LocalVerdict::Escalate);
    let (label, tone) = if failure {
        ("判断未完成", ChangeTone::Failure)
    } else if round.outcome == JudgementOutcome::Superseded {
        ("判断已取消", ChangeTone::Fact)
    } else if round.outcome == JudgementOutcome::CardPending {
        ("AI 推断 · 建议待确认", ChangeTone::Inference)
    } else if round.local == LocalVerdict::Quiet {
        ("AI 推断 · 不用打扰", ChangeTone::Inference)
    } else if inference {
        ("AI 推断 · 建议复核", ChangeTone::Inference)
    } else if round.local == LocalVerdict::Pending {
        ("本轮判断暂无结果", ChangeTone::Fact)
    } else {
        ("本轮未开始判断", ChangeTone::Fact)
    };
    Change {
        id: format!("judgement-{}", round.id),
        at_ms: round.at_ms,
        label: label.into(),
        observed: Some(round.observed_text()),
        assessment: Some(round.assessment_text()),
        suggestion: round.suggestion_text(),
        tone,
        inferred: inference,
    }
}

fn period(segment: ActivitySegment) -> Period {
    Period {
        app: segment.app,
        started_ms: segment.start_ms,
        duration_ms: segment.duration_ms,
    }
}

fn project_distribution(data: ActivityDistribution) -> Distribution {
    let recent: Vec<_> = data.activity.recent.into_iter().map(period).collect();
    let mut rows = Vec::new();
    let mut listed_ms = 0;
    for entry in data.activity.apps {
        listed_ms += entry.duration_ms;
        let periods = recent
            .iter()
            .filter(|item| item.app.as_deref() == Some(entry.app.as_str()))
            .cloned()
            .collect();
        rows.push(TimeRow {
            kind: TimeKind::App(entry.app),
            duration_ms: entry.duration_ms,
            periods,
        });
    }
    let other_ms = data
        .activity
        .focus
        .map_or(0, |focus| focus.total_ms.saturating_sub(listed_ms));
    if other_ms > 0 {
        let periods = recent
            .iter()
            .filter(|item| {
                item.app.as_deref().is_some_and(|app| {
                    !rows
                        .iter()
                        .any(|row| matches!(&row.kind, TimeKind::App(name) if name == app))
                })
            })
            .cloned()
            .collect();
        rows.push(TimeRow {
            kind: TimeKind::OtherApps,
            duration_ms: other_ms,
            periods,
        });
    }
    if data.unassigned_ms > 0 {
        rows.push(TimeRow {
            kind: TimeKind::Unassigned,
            duration_ms: data.unassigned_ms,
            periods: data.recent_unassigned.into_iter().map(period).collect(),
        });
    }
    if data.locked_ms > 0 {
        rows.push(TimeRow {
            kind: TimeKind::Locked,
            duration_ms: data.locked_ms,
            periods: recent
                .iter()
                .filter(|item| item.app.is_none())
                .cloned()
                .collect(),
        });
    }
    Distribution { rows, recent }
}

fn project_activity(data: OverviewActivity) -> Activity {
    Activity {
        recording: match data.recording {
            ControlState::Running => Recording::Running,
            ControlState::Pausing => Recording::Pausing,
            ControlState::Paused => Recording::Paused,
            ControlState::Unavailable => Recording::Unavailable,
        },
        foreground_enabled: data.foreground_enabled,
        sensors: data.sensors.map(|sensors| Sensors {
            idle_enabled: sensors.idle_enabled,
            wifi_enabled: sensors.wifi_enabled,
            wifi_connected: sensors.wifi_connected,
            power_enabled: sensors.power_enabled,
        }),
        foreground: data.foreground.map(|span| Foreground {
            app: span.app,
            started_ms: span.started_ms,
            observed_ms: span.observed_ms,
            duration_ms: span.duration_ms,
        }),
        distribution: data.distribution.map(project_distribution),
        changes: data
            .changes
            .into_iter()
            .map(|change| {
                let (id, label, observed, assessment, tone) = match change.kind {
                    ActivityChangeKind::Foreground { from, to } => (
                        format!("foreground-{}-{from}-{to}", change.at_ms),
                        format!("切换到 {to}"),
                        Some(format!("前台从 {from} 切换到 {to}。")),
                        None,
                        ChangeTone::Fact,
                    ),
                    ActivityChangeKind::Paused => (
                        format!("paused-{}", change.at_ms),
                        "暂停记录".into(),
                        Some("后台开始暂停记录。".into()),
                        None,
                        ChangeTone::Fact,
                    ),
                    ActivityChangeKind::Resumed => (
                        format!("resumed-{}", change.at_ms),
                        "恢复记录".into(),
                        Some("后台已恢复记录。".into()),
                        None,
                        ChangeTone::Normal,
                    ),
                    ActivityChangeKind::RuleJudgement { status } => {
                        use SituationStatus::*;
                        let label = match status {
                            QuietContextClear
                            | QuietClockNotAdvanced
                            | QuietLocked
                            | QuietLongIdle => "本机判断 · 暂不提醒",
                            WatchOfflineObserved
                            | WatchDismissalCooldown
                            | WatchAlreadyEscalated
                            | WatchRecovering => "本机判断 · 继续观察",
                            EscalateOfflineSustained => "本机判断 · 需要留意",
                            _ => "本机判断 · 暂无结论",
                        };
                        (
                            format!("local-{}-{status:?}", change.at_ms),
                            label.into(),
                            None,
                            Some(SituationView::Current(status).sentence().into()),
                            ChangeTone::Fact,
                        )
                    }
                };
                Change {
                    id,
                    at_ms: change.at_ms,
                    label,
                    observed,
                    assessment,
                    suggestion: None,
                    tone,
                    inferred: false,
                }
            })
            .collect(),
    }
}

pub(crate) fn beijing_time(unix_ms: i64) -> String {
    const BEIJING_OFFSET_MS: i64 = 8 * 60 * 60 * 1000;
    unix_ms
        .checked_add(BEIJING_OFFSET_MS)
        .and_then(|time| timestamp(time, "北京时间"))
        .unwrap_or_else(|| "时间不可用".into())
}

fn timestamp(unix_ms: i64, zone: &str) -> Option<String> {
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
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {zone}",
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
    let named_reviews = client.named_pending_reviews();
    let review_target = match named_reviews.as_deref() {
        Some([item]) => {
            use cyberspine_ui::overview::ReviewTarget;
            let id = ReviewItemId(item.proposal_id);
            match &item.trial {
                Some(trial) => Some(ReviewTarget {
                    id,
                    name: trial.path.clone(),
                    trial_deadline: Some(beijing_time(trial.expires_at_ms)),
                }),
                None => item.target_label.as_ref().map(|name| ReviewTarget {
                    id,
                    name: name.clone(),
                    trial_deadline: None,
                }),
            }
        }
        _ => None,
    };
    let reviews = named_reviews
        .or_else(|| client.pending_reviews())
        .map(|items| {
            items
                .into_iter()
                .map(|item| ReviewFeedItem {
                    id: ReviewItemId(item.proposal_id),
                    approve_enabled: item.approve_enabled,
                    kind: Some(match item.action_kind {
                        DismissalActionKind::OpenWorkspace => ActionKind::OpenWorkspace,
                    }),
                    remaining: match item.expiry_bucket {
                        ReviewExpiryBucket::OneMinuteOrLess => {
                            ReviewRemainingBucket::OneMinuteOrLess
                        }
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
                time: beijing_time(receipt.at_ms),
                succeeded: receipt.result.is_ok(),
                outcome: receipt_outcome(receipt),
            })
            .collect()
    });
    let activity = client.overview_activity().map(project_activity);
    let today = if activity.is_none() {
        client
            .today_activity()
            .map(cyberspine_ipc::today::activity_lines)
    } else {
        None
    };
    let judgements = client
        .recent_judgements()
        .map(|rounds| rounds.into_iter().map(judgement_change).collect());
    let overview = (activity.is_some() || judgements.is_some() || review_target.is_some())
        .then_some(Overview {
            activity,
            judgements,
            review_target,
        });
    let probe_confirmed = status.is_none()
        && reviews.is_none()
        && action_receipts.is_none()
        && overview.is_none()
        && today.is_none()
        && client.probe();
    StatusWindowInput {
        probe_confirmed,
        status,
        situation,
        escalation_draft,
        reviews,
        action_receipts,
        judgements: None,
        overview,
        today,
        daily_focus: None,
        screen: None,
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
            "近七天判断99+轮、不用打扰0次、需要再判断3次（有记录 2 天）。"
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
            ([99, 98, 0], "今天判断99+轮、不用打扰98次、需要再判断0次。"),
            ([0, 99, 98], "今天判断0轮、不用打扰99+次、需要再判断98次。"),
            ([98, 0, 99], "今天判断98轮、不用打扰0次、需要再判断99+次。"),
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
