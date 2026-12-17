use super::{Clock, Error, Host, Session, WorkspaceReviews};
use cyberspine_agent::resident::{SuggestionReview, policy_file};
use cyberspine_ipc::{ControlRevision, SuggestionCommand, SuggestionStatus};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    // Explicit launch flags remain available until a policy file takes precedence.
    Launch,
    Enabled,
}

impl Mode {
    pub(super) fn triggers(self, launch_unlock: bool, launch_return: bool) -> (bool, bool) {
        match self {
            Self::Off => (false, false),
            Self::Launch => (launch_unlock, launch_return),
            Self::Enabled => (true, true),
        }
    }
}

pub(super) struct Suggestions {
    root: Option<PathBuf>,
    reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
    ready: bool,
    mode: Mode,
    revision: ControlRevision,
    pending: Option<(ControlRevision, ControlRevision, SuggestionReview)>,
    load_error: Option<&'static str>,
    unsaved_disable: bool,
}

impl Suggestions {
    pub(super) fn open(
        root: Option<PathBuf>,
        reviews: Option<Arc<Mutex<WorkspaceReviews>>>,
        ready: bool,
        launch_opt_in: bool,
        host: &mut Host,
        now: Clock,
    ) -> Result<Self, Error> {
        let loaded = root.as_deref().map(policy_file::load).transpose();
        let (mut mode, mut load_error) = match loaded {
            Ok(Some(Some(settings))) if settings.unlock_suggestion_enabled() => {
                (Mode::Enabled, None)
            }
            Ok(Some(None) | None) if launch_opt_in => (Mode::Launch, None),
            Ok(_) => (Mode::Off, None),
            Err(error) => (Mode::Off, Some(error.message())),
        };
        if mode != Mode::Off
            && host
                .review_workspace_suggestions(now)
                .and_then(|review| host.confirm_workspace_suggestions(now, review))
                .is_err()
        {
            mode = Mode::Off;
            load_error = Some("无法恢复工作区建议。请检查后台记录后重启。");
        }
        if let Some(message) = load_error {
            eprintln!("{message}");
        }
        Ok(Self {
            root,
            reviews,
            ready,
            mode,
            revision: ControlRevision::new_instance().map_err(|_| Error::Unavailable)?,
            pending: None,
            load_error,
            unsaved_disable: false,
        })
    }

    pub(super) fn mode(&self, host: &Host) -> Mode {
        if host.settings().unlock_suggestion_enabled() {
            self.mode
        } else {
            Mode::Off
        }
    }

    pub(super) fn cancel_review(&mut self) {
        self.pending = None;
    }

    pub(super) fn command(
        &mut self,
        host: &mut Host,
        control_revision: ControlRevision,
        command: SuggestionCommand,
        now: Clock,
        unlocked: impl Fn() -> Session,
        tick: i64,
    ) -> SuggestionStatus {
        use SuggestionCommand::{Disable, Enable, Prepare, Read, Review};

        let writable = self.root.is_some() && self.load_error.is_none();
        let mut confirmation = None;
        let notice = match command {
            Read => None,
            Prepare(id) => {
                let prepared = host
                    .permits_recorded_workspace_review(unlocked())
                    .unwrap_or(false)
                    && self.reviews.as_ref().is_some_and(|reviews| {
                        reviews.lock().ok().is_some_and(|mut reviews| {
                            reviews.prepare_hint(id, now.unix_ms, tick).unwrap_or(false)
                        })
                    });
                (!prepared).then_some("这条建议暂时无法准备，请刷新后查看。")
            }

            Review
                if writable
                    && self.ready
                    && self.mode(host) == Mode::Off
                    && !self.unsaved_disable
                    && unlocked() == Session::Unlocked =>
            {
                match (
                    host.review_workspace_suggestions(now),
                    ControlRevision::new_instance(),
                ) {
                    (Ok(review), Ok(token)) => {
                        self.pending = Some((token, control_revision, review));
                        confirmation = Some(token);
                        None
                    }
                    _ => Some("无法准备开启确认，请稍后再试。"),
                }
            }
            Review => Some("当前无法开启建议，请确认后台可用且电脑已解锁。"),
            Enable(token) => {
                // A stale dialog must never burn another window's newer review.
                if !self
                    .pending
                    .as_ref()
                    .is_some_and(|(expected, _, _)| *expected == token)
                {
                    Some("这次开启确认已失效，请重新确认。")
                } else {
                    let (_, reviewed_control, review) =
                        self.pending.take().expect("matched review");
                    if !writable
                        || reviewed_control != control_revision
                        || unlocked() != Session::Unlocked
                        || host.confirm_workspace_suggestions(now, review).is_err()
                    {
                        Some("这次开启确认已失效或后台无法保存确认，请重新确认。")
                    } else {
                        match self.save(true) {
                            Ok(()) => {
                                self.mode = Mode::Enabled;
                                self.revision = self.revision.next();
                                None
                            }
                            Err(error) => {
                                host.disable_workspace_suggestions(now);
                                Some(error.message())
                            }
                        }
                    }
                }
            }
            Disable(revision) if revision == self.revision && writable => {
                self.pending = None;
                self.revision = self.revision.next();
                self.mode = Mode::Off;
                host.disable_workspace_suggestions(now);
                if let Some(reviews) = &self.reviews {
                    reviews
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .withdraw_automatic_suggestion(now.unix_ms);
                }
                self.unsaved_disable = self.save(false).is_err();
                self.unsaved_disable.then_some(
                    "本次后台已停止建议，但无法保存关闭设置。请检查目录权限后重试，重启前请确认已保存。"
                )
            }
            Disable(_) => Some("建议设置已变化，请查看当前状态后重试。"),
        };
        let enabled = self.mode(host) != Mode::Off;
        SuggestionStatus {
            enabled,
            can_enable: writable && self.ready && !enabled && !self.unsaved_disable,
            can_disable: writable && (enabled || self.unsaved_disable),
            revision: self.revision,
            confirmation,
            notice: if matches!(command, Prepare(_)) {
                notice.map(str::to_owned)
            } else {
                notice
                    .or(self.load_error)
                    .or_else(|| {
                        if self.unsaved_disable {
                            Some("本次后台已停用建议，关闭设置尚未保存。")
                        } else if !self.ready {
                            Some("需要先登记工作区，并启用前台应用和空闲检测。登记后请重启后台。")
                        } else if self.root.is_none() {
                            Some("找不到后台的本地设置目录。")
                        } else {
                            None
                        }
                    })
                    .map(str::to_owned)
            },
        }
    }

    fn save(&self, enabled: bool) -> Result<(), policy_file::Error> {
        policy_file::save_suggestions(
            self.root.as_deref().ok_or(policy_file::Error::Access)?,
            enabled,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::tests::Scratch;
    use cyberspine_ipc::{ReviewReason, SuggestionCommand::*};
    use std::{fs, time::Duration};

    fn host(now: Clock) -> Host {
        let mut host = Host::new(now, None, Duration::ZERO, Vec::new()).unwrap();
        host.start(now);
        host
    }

    #[test]
    fn confirmation_is_single_use_and_disable_blocks_both_paths_across_restart() {
        let scratch = Scratch::new();
        let root = Some(scratch.0.clone());
        let review_store = Arc::new(Mutex::new(
            WorkspaceReviews::open(
                &scratch.0.join("approvals.db"),
                &[scratch.register_directory()],
            )
            .unwrap(),
        ));
        let at = |unix_ms| Clock {
            unix_ms,
            offset_minutes_east: 480,
        };
        let mut live = host(at(1000));
        let mut settings = Suggestions::open(
            root.clone(),
            Some(review_store.clone()),
            true,
            false,
            &mut live,
            at(1000),
        )
        .unwrap();
        let control = ControlRevision::new_instance().unwrap();
        let session = || Session::Unlocked;
        let read = settings.command(&mut live, control, Read, at(1000), session, 1000);
        assert!(!read.enabled && read.can_enable);
        assert_eq!(settings.mode(&live).triggers(true, true), (false, false));

        let get_review = |settings: &mut Suggestions, live: &mut Host, ms| {
            settings
                .command(live, control, Review, at(ms), session, ms)
                .confirmation
                .unwrap()
        };
        let expired = get_review(&mut settings, &mut live, 1000);
        for (token, time) in [(expired, 61_000), (expired, 61_001)] {
            let result =
                settings.command(&mut live, control, Enable(token), at(time), session, time);
            assert!(!result.enabled && result.notice.is_some());
        }
        let locked = get_review(&mut settings, &mut live, 61_010);
        assert!(
            !settings
                .command(
                    &mut live,
                    control,
                    Enable(locked),
                    at(61_011),
                    || { Session::Locked },
                    61_011
                )
                .enabled
        );
        let stale = get_review(&mut settings, &mut live, 61_020);
        assert!(
            !settings
                .command(
                    &mut live,
                    control.next(),
                    Enable(stale),
                    at(61_021),
                    session,
                    61_021,
                )
                .enabled
        );
        let approved = get_review(&mut settings, &mut live, 61_030);
        let enabled = settings.command(
            &mut live,
            control,
            Enable(approved),
            at(61_031),
            session,
            61_031,
        );
        assert!(enabled.enabled && enabled.can_disable && enabled.notice.is_none());
        assert_eq!(settings.mode(&live).triggers(false, false), (true, true));
        assert!(
            policy_file::load(&scratch.0)
                .unwrap()
                .unwrap()
                .unlock_suggestion_enabled()
        );

        let now = at(61_040);
        let id = {
            let mut reviews = review_store.lock().unwrap();
            reviews
                .offer_suggestion(now.unix_ms, 0, 0, ReviewReason::AppReturn)
                .unwrap();
            reviews
                .current_review(now.unix_ms)
                .unwrap()
                .unwrap()
                .identity
                .proposal_id
        };
        let disabled = settings.command(
            &mut live,
            control,
            Disable(enabled.revision),
            at(61_041),
            session,
            61_041,
        );
        assert!(!disabled.enabled && disabled.can_enable && disabled.notice.is_none());
        assert_eq!(settings.mode(&live).triggers(true, true), (false, false));
        {
            let mut reviews = review_store.lock().unwrap();
            assert!(reviews.current_review(61_042).unwrap().is_none());
            assert!(reviews.approve(id, 61_042).is_err());
            // Manual requests use the same review reason as an unlock, but stay live.
            reviews
                .offer_resume(70_000, 9_000, 0, ReviewReason::Unlock)
                .unwrap();
        }
        settings.command(
            &mut live,
            control,
            Disable(disabled.revision),
            at(70_001),
            session,
            70_001,
        );
        assert!(
            review_store
                .lock()
                .unwrap()
                .current_review(70_002)
                .unwrap()
                .is_some()
        );
        let mut restarted = host(at(80_000));
        let saved = Suggestions::open(root, None, true, true, &mut restarted, at(80_000)).unwrap();
        assert_eq!(saved.mode(&restarted).triggers(true, true), (false, false));
    }

    #[test]
    fn a_failed_save_keeps_runtime_off_and_allows_retry() {
        let scratch = Scratch::new();
        let root = Some(scratch.0.clone());
        let now = Clock {
            unix_ms: 1000,
            offset_minutes_east: 480,
        };
        let mut live = host(now);
        let mut settings = Suggestions::open(root, None, true, true, &mut live, now).unwrap();
        assert_eq!(settings.mode(&live).triggers(false, true), (false, true));
        // Seed a previously saved on state and make the staging path unwritable.
        policy_file::save_suggestions(&scratch.0, true).unwrap();
        let stage = scratch.0.join("policy-settings.conf.new");
        fs::create_dir(&stage).unwrap();

        let control = ControlRevision::new_instance().unwrap();
        let off = settings.command(
            &mut live,
            control,
            Disable(settings.revision),
            now,
            || Session::Unlocked,
            now.unix_ms,
        );
        assert!(!off.enabled && !off.can_enable && off.can_disable && off.notice.is_some());
        assert_eq!(settings.mode(&live).triggers(true, true), (false, false));
        assert!(
            policy_file::load(&scratch.0)
                .unwrap()
                .unwrap()
                .unlock_suggestion_enabled()
        );

        fs::remove_dir(&stage).unwrap();
        let retry = settings.command(
            &mut live,
            control,
            Disable(off.revision),
            now,
            || Session::Unlocked,
            now.unix_ms,
        );
        assert!(!retry.enabled && retry.can_enable && !retry.can_disable && retry.notice.is_none());
        assert!(
            !policy_file::load(&scratch.0)
                .unwrap()
                .unwrap()
                .unlock_suggestion_enabled()
        );
    }
}
