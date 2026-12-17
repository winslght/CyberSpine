//! Reuse recorded foreground spans to judge a return to one registered app.

use super::{Clock, Recorder, Timeline, day_start, wrap_up};
use crate::desktop_resident::{Error, Host, Session, WorkspaceReviews, top_brain::Poll};
use cyberspine_app::workspace_review::Offer;
use cyberspine_core::review::Status;
use rusqlite::{OptionalExtension, params};
use std::sync::Mutex;

const MIN_AWAY_MS: i64 = 5_000;
const MAX_AWAY_MS: i64 = 2 * 60_000;
const MIN_RETURN_MS: i64 = 15_000;

pub(in crate::desktop_resident) struct Watch {
    scope: Option<(String, usize)>,
    checked_start: Option<i64>,
    finished: bool,
}

impl Watch {
    pub(in crate::desktop_resident) fn new(app: String, target: usize) -> Self {
        Self {
            scope: Some((app, target)),
            checked_start: None,
            finished: false,
        }
    }

    pub(in crate::desktop_resident) fn registered_apps() -> Self {
        Self {
            scope: None,
            checked_start: None,
            finished: false,
        }
    }

    pub(in crate::desktop_resident) fn consider(
        &mut self,
        timeline: &Timeline,
        host: &mut Host,
        reviews: &Mutex<WorkspaceReviews>,
        poll: &Poll,
        session: Session,
    ) -> Result<(), Error> {
        let matched = if self.finished {
            None
        } else {
            let recorder = timeline.0.lock().map_err(|_| Error::Unavailable)?;
            match self.read(&recorder, poll.now) {
                Ok(true) => recorder.active.as_ref().and_then(|run| run.app.clone()),
                Ok(false) => None,
                Err(_) => {
                    eprintln!("本地判断暂时无法核对活动记录。");
                    None
                }
            }
        };
        let now = poll.now.unix_ms;
        let mut reviews = reviews.lock().map_err(|_| Error::Unavailable)?;
        let target = matched.and_then(|app| {
            if let Some((_, target)) = self.scope {
                Some(target)
            } else {
                reviews.resume_target(&app)
            }
        });
        let Some(target) = target else {
            return reviews.observe(now, poll.tick, false);
        };
        self.finished = self.scope.is_some();
        let admitted = host.permits_recorded_workspace_review(session)?;
        let result = if admitted {
            offer(&mut reviews, now, poll.tick, target)?
        } else {
            reviews.observe(now, poll.tick, false)?;
            "当前状态不适合询问，未提出打开建议。"
        };
        if !result.is_empty() {
            eprintln!(
                "本地判断：已登记的应用持续在前台，短暂切走后又回到前台至少 {} 秒。{}",
                MIN_RETURN_MS / 1_000,
                result,
            );
        }
        Ok(())
    }

    fn read(&mut self, recorder: &Recorder, now: Clock) -> rusqlite::Result<bool> {
        let Some(run) = &recorder.active else {
            return Ok(false);
        };
        let Some((id, end)) = run.saved else {
            return Ok(false);
        };
        let Some(app) = &run.app else {
            return Ok(false);
        };
        if recorder.failed
            || run.last.at != now.unix_ms
            || self.checked_start == Some(run.start)
            || end - run.start < MIN_RETURN_MS
            || self
                .scope
                .as_ref()
                .is_some_and(|(expected, _)| !app.eq_ignore_ascii_case(expected))
        {
            return Ok(false);
        }
        self.checked_start = Some(run.start);
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        // Require two exact handoffs and only these three rows across the
        // interval. Idle, lock, missing samples and overlapping spans cannot
        // stand in for a short visit to another app.
        let mut query = recorder.db.prepare_cached(
            "SELECT 1
             FROM segments AS away
             JOIN segments AS before ON before.end_ms = away.start_ms
             WHERE away.end_ms = ?2
               AND away.app <> ?3 COLLATE NOCASE
               AND away.end_ms - away.start_ms BETWEEN ?4 AND ?5
               AND before.app = ?3 COLLATE NOCASE AND before.end_reason = 'switch'
               AND before.end_ms - MAX(before.start_ms, ?1) >= ?6
               AND (SELECT COUNT(*) FROM segments AS span
                    WHERE span.end_ms > MAX(before.start_ms, ?1)
                      AND span.start_ms < ?7) = 3
               AND EXISTS (SELECT 1 FROM segments AS returned
                           WHERE returned.rowid = ?8 AND returned.start_ms = ?2
                             AND returned.end_ms = ?7 AND returned.app = ?3 COLLATE NOCASE)",
        )?;
        query
            .query_row(
                params![
                    day,
                    run.start,
                    app,
                    MIN_AWAY_MS,
                    MAX_AWAY_MS,
                    wrap_up::MIN_MS,
                    end,
                    id
                ],
                |_| Ok(()),
            )
            .optional()
            .map(|matched| matched.is_some())
    }
}

fn offer(
    reviews: &mut WorkspaceReviews,
    now: i64,
    tick: i64,
    target: usize,
) -> Result<&'static str, Error> {
    reviews.refresh_proactivity(now);
    if reviews
        .current_review_for_target(now, target)?
        .is_some_and(|review| matches!(review.status, Status::Pending { .. }))
    {
        return Ok("已有待确认的建议，这次未再询问。");
    }
    Ok(
        match reviews.offer_suggestion(
            now,
            tick,
            target,
            cyberspine_ipc::ReviewReason::AppReturn,
        )? {
            Offer::Pending
                if reviews
                    .confirmation_for_target(now, target)?
                    .is_some_and(|view| view.blocked.is_none()) =>
            {
                "待确认的建议：打开已登记的工作目录。"
            }
            Offer::Pending | Offer::WorkspaceUnavailable => {
                "无法核对已登记的工作目录，暂时无法打开。"
            }
            Offer::Skipped => "暂时无法提出打开建议。",
            Offer::Suggested => "",
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{
        PollSelection, SituationSignals, resume,
        tests::{Scratch, capture_resident_log},
        today::{Reading, RecordedLock},
    };
    use cyberspine_agent::resident::desktop::{PollSource, PollUnavailable};
    use cyberspine_app::workspace_review::{WorkspaceBinding, WorkspaceRegistration};
    use cyberspine_cognition::wake_gate::situation::SituationTelemetry;
    use cyberspine_executor::{OpenError, Opener};
    use cyberspine_ipc::{ControlRevision, WorkspaceResumeReply, today::ActivitySegment};
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    const PRIVATE_APP: &str = "task282-private-app.exe";

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        }
    }

    fn record(timeline: &Timeline, until: i64, away: Option<Reading<'_>>) -> ControlRevision {
        let revision = ControlRevision::new_instance().unwrap();
        for ms in (0..=until).step_by(1_000) {
            let reading = match ms {
                0..600_000 => Some(Reading::App(PRIVATE_APP)),
                600_000..630_000 => away.as_ref().map(|reading| match reading {
                    Reading::App(app) => Reading::App(app),
                    Reading::Locked => Reading::Locked,
                    Reading::Idle => Reading::Idle,
                    Reading::Unavailable(reason) => Reading::Unavailable(*reason),
                }),
                _ => Some(Reading::App(PRIVATE_APP)),
            };
            timeline.observe(at(ms), ms, revision, reading);
        }
        revision
    }

    #[test]
    fn return_requires_saved_continuous_app_spans() {
        for away in [
            Some(Reading::App("Browser.exe")),
            Some(Reading::Locked),
            Some(Reading::Idle),
            None,
        ] {
            let expected = matches!(away, Some(Reading::App(_)));
            let scratch = Scratch::new();
            let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
            let revision = record(&timeline, 644_000, away);
            let mut watch = Watch::new(PRIVATE_APP.to_ascii_uppercase(), 0);
            assert!(
                !watch
                    .read(&timeline.0.lock().unwrap(), at(644_000))
                    .unwrap()
            );
            timeline.observe(
                at(645_000),
                645_000,
                revision,
                Some(Reading::App(PRIVATE_APP)),
            );
            assert_eq!(
                watch
                    .read(&timeline.0.lock().unwrap(), at(645_000))
                    .unwrap(),
                expected
            );
            assert!(
                !watch
                    .read(&timeline.0.lock().unwrap(), at(645_000))
                    .unwrap()
            );
            if expected {
                let recorder = timeline.0.lock().unwrap();
                recorder
                    .db
                    .execute(
                        "INSERT INTO segments (app, start_ms, end_ms) VALUES ('Other.exe', ?1, ?2)",
                        [at(610_000).unix_ms, at(620_000).unix_ms],
                    )
                    .unwrap();
                let mut watch = Watch::new(PRIVATE_APP.into(), 0);
                assert!(!watch.read(&recorder, at(645_000)).unwrap());
            }
        }
    }

    #[test]
    fn unlock_and_return_keep_both_pending_cards_in_either_order() {
        for unlock_first in [true, false] {
            let scratch = Scratch::new();
            let notes = scratch.register_directory();
            let terminal = scratch.0.join("terminal");
            std::fs::create_dir(&terminal).unwrap();
            let reviews = Mutex::new(
                WorkspaceReviews::open_for_resume(
                    &scratch.0.join("approvals.db"),
                    &[
                        WorkspaceBinding {
                            app: "Editor.exe".into(),
                            registration: notes,
                        },
                        WorkspaceBinding {
                            app: "Terminal.exe".into(),
                            registration: WorkspaceRegistration {
                                display_name: "Terminal files".into(),
                                path: terminal,
                            },
                        },
                    ],
                    false,
                )
                .unwrap(),
            );
            let tick = 100_000;
            let now = at(tick);
            let unlock = || {
                resume::on_unlock(
                    &reviews,
                    now,
                    tick,
                    RecordedLock {
                        end_ms: now.unix_ms,
                        before: Some(ActivitySegment {
                            app: Some("Editor.exe".into()),
                            start_ms: now.unix_ms - 62_000,
                            duration_ms: 61_000,
                        }),
                    },
                )
            };
            let app_return = || {
                let mut reviews = reviews.lock().unwrap();
                let target = reviews.resume_target("terminal.exe").unwrap();
                offer(&mut reviews, now.unix_ms, tick, target).unwrap()
            };
            let cards = || {
                let mut reviews = reviews.lock().unwrap();
                reviews
                    .confirmations(now.unix_ms)
                    .unwrap()
                    .into_iter()
                    .map(|view| {
                        (
                            view.confirmation.review.identity.proposal_id,
                            view.confirmation.display_name.unwrap().to_owned(),
                            view.details,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            if unlock_first {
                assert!(matches!(unlock(), WorkspaceResumeReply::Ready { .. }));
            } else {
                assert!(app_return().starts_with("待确认的建议"));
            }
            let first = cards().pop().unwrap();
            if unlock_first {
                assert!(app_return().starts_with("待确认的建议"));
            } else {
                assert!(matches!(unlock(), WorkspaceResumeReply::Ready { .. }));
            }
            let both = cards();
            assert_eq!(both.len(), 2);
            assert_eq!(both[0], first);
            assert_ne!(both[0].0, both[1].0);
            let unlock_card = &both[usize::from(!unlock_first)];
            assert_eq!(unlock_card.1, "Workspace");
            assert_eq!(unlock_card.2.reason, cyberspine_ipc::ReviewReason::Unlock);
            let return_card = &both[usize::from(unlock_first)];
            assert_eq!(return_card.1, "Terminal files");
            assert_eq!(
                return_card.2.reason,
                cyberspine_ipc::ReviewReason::AppReturn
            );
            assert!(
                both.iter()
                    .all(|card| card.2.expires_at_ms == now.unix_ms + 60_000)
            );

            assert_eq!(unlock(), WorkspaceResumeReply::AlreadyPending);
            assert!(app_return().starts_with("已有待确认的建议"));
            assert_eq!(cards(), both);
        }
    }

    #[test]
    fn recorded_return_creates_an_ordinary_review_and_opens_only_after_approval() {
        const PRIVATE_WORKSPACE: &str = "task282-private-workspace";
        let test = concat!(
            module_path!(),
            "::recorded_return_creates_an_ordinary_review_and_opens_only_after_approval"
        );
        if let Some((stdout, stderr)) = capture_resident_log(test) {
            for private in [
                PRIVATE_APP,
                PRIVATE_WORKSPACE,
                "10 分钟",
                "30 秒",
                "47 分钟",
            ] {
                assert!(
                    !stdout.contains(private) && !stderr.contains(private),
                    "活动明细进入了日志"
                );
            }
            assert!(stderr.contains("当前状态不适合询问，未提出打开建议。"));
            assert!(stderr.contains("短暂切走后又回到前台至少 15 秒。待确认的建议"));
            assert!(stderr.contains("锁屏前连续位于前台至少 1 分钟"));
            return;
        }

        resume::explain_unlock(WorkspaceResumeReply::Ready {
            app: PRIVATE_APP.into(),
            workspace: PRIVATE_WORKSPACE.into(),
            foreground_ms: 47 * 60_000,
        });

        struct Editor;
        impl PollSource for Editor {
            fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
                Ok(PRIVATE_APP.into())
            }
            fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
                Ok(0)
            }
        }
        struct RecordingOpener(Arc<Mutex<Vec<PathBuf>>>);
        impl Opener for RecordingOpener {
            fn open(&mut self, path: &Path) -> Result<(), OpenError> {
                self.0.lock().unwrap().push(path.to_owned());
                Ok(())
            }
        }

        let scratch = Scratch::new();
        let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
        let registration = scratch.register_directory();
        let db = scratch.0.join("approvals.db");
        let opened = Arc::new(Mutex::new(Vec::new()));
        let bindings = [WorkspaceBinding {
            app: PRIVATE_APP.into(),
            registration: WorkspaceRegistration {
                display_name: registration.display_name.clone(),
                path: registration.path.clone(),
            },
        }];
        let reviews = Mutex::new(
            WorkspaceReviews::open_for_resume_with_opener(&db, &bindings, false, || {
                RecordingOpener(opened.clone())
            })
            .unwrap(),
        );
        let mut host = Host::start_with_desktop(
            at(0),
            vec![],
            Editor,
            PollSelection {
                foreground: true,
                idle: true,
            },
        )
        .unwrap();
        let mut watch = Watch::registered_apps();
        let tick = 645_000;
        let now = at(tick);
        record(&timeline, tick, Some(Reading::App("Browser.exe")));
        host.poll_with_coarse_signals(now, tick, Session::Unlocked, SituationSignals::default())
            .unwrap();
        let poll = Poll {
            now,
            tick,
            telemetry: SituationTelemetry::Unavailable,
            assessment: None,
            wake_allowed: false,
            dismissal_cooldown: false,
            blocked: None,
        };
        let mut locked_watch = Watch::new(PRIVATE_APP.into(), 0);
        locked_watch
            .consider(&timeline, &mut host, &reviews, &poll, Session::Locked)
            .unwrap();
        assert!(
            reviews
                .lock()
                .unwrap()
                .current_review(now.unix_ms)
                .unwrap()
                .is_none()
        );
        watch
            .consider(&timeline, &mut host, &reviews, &poll, Session::Unlocked)
            .unwrap();
        let id = {
            let mut reviews = reviews.lock().unwrap();
            let view = reviews.confirmation(now.unix_ms).unwrap().unwrap();
            assert_eq!(view.confirmation.display_name, Some("Workspace"));
            assert!(matches!(
                view.confirmation.review.status,
                Status::Pending { .. }
            ));
            assert!(opened.lock().unwrap().is_empty());
            let id = view.confirmation.review.identity.proposal_id;
            assert!(reviews.approve(id ^ 1, now.unix_ms).is_err());
            assert!(opened.lock().unwrap().is_empty());
            assert_eq!(reviews.approve(id, now.unix_ms).unwrap().result, Ok(()));
            assert!(reviews.approve(id, now.unix_ms).is_err());
            id
        };
        assert_eq!(
            *opened.lock().unwrap(),
            [registration.path.canonicalize().unwrap()]
        );
        assert_eq!(watch.checked_start, Some(at(630_000).unix_ms));
        assert!(!watch.finished);
        drop(reviews);
        let mut restarted = WorkspaceReviews::open_for_resume(&db, &bindings, false).unwrap();
        let receipt = restarted.recent_receipts().unwrap().pop().unwrap();
        assert_eq!(receipt.proposal_id, id);
        assert_eq!(receipt.result, Ok(()));
    }
}
