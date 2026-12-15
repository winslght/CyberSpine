//! A manual request to get back to a registered workspace after a recorded lock.

use super::{Clock, DesktopProviders, DismissalFailure, Session, today::Timeline};
use cyberspine_app::workspace_review::Offer;
use cyberspine_core::review::Status;
use cyberspine_ipc::{MAX_REVIEW_LABEL_BYTES, WorkspaceResumeHandler, WorkspaceResumeReply};
use std::{sync::Arc, time::Instant};

const MAX_SINCE_LOCK_MS: i64 = 5 * 60_000;
const MIN_FOREGROUND_MS: u64 = 60_000;

pub(super) struct Request<F> {
    pub desktop: DesktopProviders<F>,
    pub timeline: Option<Arc<Timeline>>,
    pub start: Instant,
}

impl<F> WorkspaceResumeHandler for Request<F>
where
    F: Fn() -> Option<(Clock, Session)> + Send + Sync,
{
    fn request_workspace_resume(&self) -> WorkspaceResumeReply {
        use WorkspaceResumeReply::*;

        self.desktop
            .with_live_reviews(|reviews, now| {
                // Use the resident's observed time and the same Beijing day as the timeline.
                let clock = Clock {
                    unix_ms: now,
                    offset_minutes_east: 0,
                };
                let Some(timeline) = &self.timeline else {
                    return Ok(RecordingUnavailable);
                };
                let lock = match timeline.latest_lock(clock) {
                    Ok(Some(lock))
                        if (0..MAX_SINCE_LOCK_MS).contains(&now.saturating_sub(lock.end_ms)) =>
                    {
                        lock
                    }
                    Ok(_) => return Ok(NoRecentLock),
                    Err(_) => return Ok(RecordingUnavailable),
                };
                let Some(before) = lock
                    .before
                    .filter(|before| before.duration_ms >= MIN_FOREGROUND_MS)
                else {
                    return Ok(NoMatchingActivity);
                };
                let Some(app) = before.app else {
                    return Ok(NoMatchingActivity);
                };
                let Some(target) = reviews.resume_target(&app) else {
                    return Ok(NoMatchingActivity);
                };

                if reviews
                    .current_review(now)
                    .map_err(|_| DismissalFailure::Unavailable)?
                    .is_some_and(|review| matches!(review.status, Status::Pending { .. }))
                {
                    return Ok(AlreadyPending);
                }
                match reviews
                    .offer_resume(now, super::elapsed_ms(self.start), target)
                    .map_err(|_| DismissalFailure::Unavailable)?
                {
                    Offer::Pending => {}
                    Offer::Skipped => return Ok(NoReview),
                    Offer::WorkspaceUnavailable => return Ok(WorkspaceUnavailable),
                }
                let Some(view) = reviews
                    .confirmation(now)
                    .map_err(|_| DismissalFailure::Unavailable)?
                    .filter(|view| {
                        matches!(view.confirmation.review.status, Status::Pending { .. })
                    })
                else {
                    return Ok(NoReview);
                };
                let Some(workspace) = view
                    .confirmation
                    .display_name
                    .filter(|name| name.len() <= MAX_REVIEW_LABEL_BYTES)
                else {
                    return Ok(WorkspaceUnavailable);
                };
                Ok(Ready {
                    app,
                    foreground_ms: before.duration_ms,
                    workspace: workspace.to_owned(),
                })
            })
            .unwrap_or(Unavailable)
    }
}

pub(super) fn valid_app(app: &str) -> bool {
    app.len() <= 128
        && app.len() > 4
        && app.to_ascii_lowercase().ends_with(".exe")
        && app == app.trim()
        && !app.contains(['\\', '/', ':', '<', '>', '"', '|', '?', '*'])
        && !app.chars().any(char::is_control)
}

#[cfg(windows)]
pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    use WorkspaceResumeReply::*;
    use cyberspine_ipc::{
        Role,
        windows::{Client, read_ui_token, resident_image_verifier},
    };
    use std::process::ExitCode;

    if !args.is_empty() {
        eprintln!("用法：cyberspine --resume-workspace");
        return ExitCode::from(2);
    }
    let reply = (|| {
        let token = read_ui_token().ok()?;
        let verify = std::env::current_exe()
            .and_then(resident_image_verifier)
            .ok()?;
        Client::open_pipe(Role::Ui, token, verify).request_workspace_resume()
    })();
    match reply {
        Some(Ready {
            app,
            foreground_ms,
            workspace,
        }) => {
            println!(
                "锁屏前，{app} 连续在前台至少 {} 分钟。你已为它登记「{workspace}」。请在 CyberSpine 的待确认事项中批准打开。",
                foreground_ms / 60_000
            );
        }
        Some(AlreadyPending) => println!("已有一条待确认的打开建议，请在 CyberSpine 中查看。"),
        Some(NoRecentLock) => println!("今天没有近五分钟内的锁屏记录，没有生成建议。"),
        Some(NoMatchingActivity) => {
            println!("没有找到已登记应用在锁屏前连续位于前台至少一分钟的记录。");
        }
        Some(NoReview) => println!("现在无法再次提出打开建议，请稍后再试。"),
        Some(WorkspaceUnavailable) => println!("无法核对登记的工作区，暂时无法批准打开。"),
        Some(NotEnabled) => println!("当前未启用解锁后接着做。"),
        Some(RecordingUnavailable) => {
            eprintln!("现在读不到活动记录。");
            return ExitCode::FAILURE;
        }
        Some(Unavailable) => {
            eprintln!("现在无法检查工作区。请检查 CyberSpine 是否正在记录，以及电脑是否已解锁。");
            return ExitCode::FAILURE;
        }
        None => {
            eprintln!("无法连接支持此功能的 CyberSpine 后台。");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
