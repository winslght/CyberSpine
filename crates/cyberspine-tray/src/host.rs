use cyberspine_ipc::{
    ControlRequest, ControlState, ControlStatus, ControlTarget, PerceptionFreshness,
    today::{TodayStatus, duration_text},
};
use std::time::{Duration, Instant};

use crate::{
    MenuEntry, ResidentStatusSnapshot, TrayIntent, TrayMenu, TrayStatus, open_status_window_entry,
    status::{DraftBucket, HeartbeatBucket, ResidentBucket},
};

const MAX_AGE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(super) struct StatusRead {
    pub(super) started_at: Instant,
    pub(super) evidence: StatusEvidence,
    pub(super) control: Option<ControlStatus>,
}

#[derive(Clone, Copy)]
pub(super) enum StatusEvidence {
    Snapshot(ResidentStatusSnapshot),
    Ready,
}

impl StatusRead {
    pub(super) fn expires_at(self) -> Option<Instant> {
        (self.control.is_some()
            || matches!(
                self.evidence,
                StatusEvidence::Ready
                    | StatusEvidence::Snapshot(ResidentStatusSnapshot::Current { .. })
            ))
        .then(|| self.started_at + MAX_AGE)
    }

    pub(super) fn view_at(self, now: Instant) -> HostView {
        if self.expires_at().is_some_and(|expires| now >= expires) {
            return HostView::from_snapshot(ResidentStatusSnapshot::Stale);
        }
        if let Some(control) = self.control {
            let resident = match control.state {
                ControlState::Running => ResidentBucket::Running,
                ControlState::Paused => ResidentBucket::Paused,
                ControlState::Pausing => {
                    return HostView {
                        icon: HostIcon::Connected,
                        label: "正在暂停 · 等待正在处理的请求结束",
                    };
                }
                ControlState::Unavailable => {
                    return HostView {
                        icon: HostIcon::Connected,
                        label: "后台已连接 · 暂停控制不可用",
                    };
                }
            };
            let (draft, pending_reviews) = match self.evidence {
                StatusEvidence::Snapshot(ResidentStatusSnapshot::Current {
                    draft,
                    pending_reviews,
                    ..
                }) => (draft, pending_reviews),
                _ => (DraftBucket::Unknown, None),
            };
            return HostView::from_snapshot(ResidentStatusSnapshot::Current {
                resident,
                heartbeat: heartbeat(control.heartbeat),
                draft,
                pending_reviews,
            });
        }
        match self.evidence {
            StatusEvidence::Snapshot(snapshot) => HostView::from_snapshot(snapshot),
            StatusEvidence::Ready => HostView {
                icon: HostIcon::Connected,
                label: "后台已连接 · 状态不可用",
            },
        }
    }

    pub(super) fn info_lines(self, now: Instant, today: TodayStatus) -> [String; 3] {
        let fresh = self.expires_at().is_some_and(|expires| now < expires);
        let today = if fresh { today } else { TodayStatus::default() };
        let state = if !fresh {
            "暂无"
        } else if let Some(control) = self.control {
            match control.state {
                ControlState::Running => "运行中",
                ControlState::Paused => "已暂停",
                ControlState::Pausing => "正在暂停",
                ControlState::Unavailable => "暂无",
            }
        } else {
            match self.evidence {
                StatusEvidence::Snapshot(ResidentStatusSnapshot::Current {
                    resident: ResidentBucket::Running,
                    ..
                }) => "运行中",
                StatusEvidence::Snapshot(ResidentStatusSnapshot::Current {
                    resident: ResidentBucket::Paused,
                    ..
                }) => "已暂停",
                _ => "暂无",
            }
        };
        [
            today.focus.map_or_else(
                || "今日专注 暂无 · 最长一段 暂无".into(),
                |focus| {
                    format!(
                        "今日专注 {} · 最长一段 {}",
                        duration_text(focus.total_ms),
                        duration_text(focus.longest_ms),
                    )
                },
            ),
            format!(
                "最近判断 · {}",
                today
                    .latest_judgement
                    .map_or("暂无", |judgement| judgement.sentence())
            ),
            format!("状态 · {state}"),
        ]
    }

    pub(super) fn control_entry(self, now: Instant) -> (&'static str, Option<ControlRequest>) {
        if self.expires_at().is_some_and(|expires| now >= expires) {
            return ("暂停/恢复记录（后台程序状态已过期）", None);
        }
        let Some(control) = self.control else {
            let label = match self.evidence {
                StatusEvidence::Snapshot(ResidentStatusSnapshot::Disconnected) => {
                    "暂停/恢复记录（后台暂不可用）"
                }
                StatusEvidence::Snapshot(ResidentStatusSnapshot::Unknown) => {
                    "暂停/恢复记录（等待后台程序状态）"
                }
                _ => "暂停/恢复记录（控制不可用）",
            };
            return (label, None);
        };
        let (label, target) = match control.state {
            ControlState::Running => ("暂停记录", ControlTarget::PauseFull),
            ControlState::Paused => ("恢复记录", ControlTarget::Resume),
            ControlState::Pausing => return ("暂停处理中", None),
            ControlState::Unavailable => return ("暂停/恢复记录（控制不可用）", None),
        };
        (
            label,
            Some(ControlRequest {
                target,
                revision: control.revision,
            }),
        )
    }

    pub(super) fn launch_availability(self, now: Instant) -> LaunchAvailability {
        use ResidentStatusSnapshot as Snapshot;
        use StatusEvidence::{Ready, Snapshot as Observed};

        if self.expires_at().is_some_and(|expires| now >= expires) {
            return LaunchAvailability::Stale;
        }
        if self.control.is_some() {
            return LaunchAvailability::Connected;
        }
        match self.evidence {
            Observed(Snapshot::Disconnected)
            | Observed(Snapshot::Current {
                resident: ResidentBucket::NotStarted,
                ..
            }) => LaunchAvailability::Available,
            Ready | Observed(Snapshot::Current { .. }) => LaunchAvailability::Connected,
            Observed(Snapshot::Unknown) => LaunchAvailability::Unknown,
            Observed(Snapshot::Stale) => LaunchAvailability::Stale,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LaunchAvailability {
    Available,
    Connected,
    Unknown,
    Stale,
}

pub(super) enum ResidentLaunch<T> {
    Idle,
    Starting(T),
    Running(T),
    Failed(&'static str),
}

impl<T> ResidentLaunch<T> {
    pub(super) fn entry(&self, availability: LaunchAvailability) -> (&'static str, bool) {
        match availability {
            _ if let Self::Failed(reason) = self => {
                (*reason, availability == LaunchAvailability::Available)
            }
            LaunchAvailability::Connected => ("后台已在运行", false),
            _ if matches!(self, Self::Starting(_)) => ("正在启动后台 · 等待连接", false),
            _ if matches!(self, Self::Running(_)) => ("等待重新连接后台程序", false),
            LaunchAvailability::Unknown => ("启动后台（等待状态）", false),
            LaunchAvailability::Stale => ("启动后台（上次状态已过期）", false),
            LaunchAvailability::Available => ("启动后台", true),
        }
    }

    pub(super) fn begin(
        &mut self,
        availability: LaunchAvailability,
        start: impl FnOnce() -> Result<T, &'static str>,
    ) -> bool {
        if !self.entry(availability).1 {
            return false;
        }
        self.start(start);
        true
    }

    pub(super) fn start(&mut self, start: impl FnOnce() -> Result<T, &'static str>) {
        *self = match start() {
            Ok(child) => Self::Starting(child),
            Err(reason) => Self::Failed(reason),
        };
    }

    pub(super) fn observe(&mut self, availability: LaunchAvailability) {
        if availability == LaunchAvailability::Connected
            && matches!(self, Self::Starting(_))
            && let Self::Starting(child) = std::mem::replace(self, Self::Idle)
        {
            *self = Self::Running(child);
        }
    }

    #[cfg(windows)]
    pub(super) fn awaiting_connection(&self) -> bool {
        matches!(self, Self::Starting(_))
    }

    pub(super) fn child(&self) -> Option<&T> {
        match self {
            Self::Starting(child) | Self::Running(child) => Some(child),
            _ => None,
        }
    }

    #[cfg(windows)]
    pub(super) fn take_child(&mut self) -> Option<T> {
        match std::mem::replace(self, Self::Idle) {
            Self::Starting(child) | Self::Running(child) => Some(child),
            _ => None,
        }
    }

    pub(super) fn launcher_exited(&mut self, reason: &'static str) {
        *self = Self::Failed(reason);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HostIcon {
    Running,
    Connected,
    Paused,
    Unavailable,
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HostView {
    pub(super) icon: HostIcon,
    pub(super) label: &'static str,
}

impl HostView {
    fn from_snapshot(snapshot: ResidentStatusSnapshot) -> Self {
        let menu = TrayMenu::from_resident_status(snapshot);
        let current = matches!(snapshot, ResidentStatusSnapshot::Current { .. });
        let (icon, label) = match menu.status {
            TrayStatus::Running => (HostIcon::Running, menu.tooltip_text()),
            TrayStatus::Paused => (HostIcon::Paused, "已暂停"),
            TrayStatus::Stale if current => {
                (HostIcon::Stale, "后台已连接 · 记录已有一段时间未更新")
            }
            TrayStatus::Stale => (HostIcon::Unavailable, "后台暂不可用 · 上次状态已过期"),
            TrayStatus::Unknown if current => (HostIcon::Connected, "后台已连接 · 暂无记录状态"),
            TrayStatus::Unknown => (HostIcon::Unavailable, "后台程序连接状态未知"),
            TrayStatus::Disconnected => (HostIcon::Unavailable, menu.tooltip_text()),
            TrayStatus::NotStarted => (HostIcon::Unavailable, menu.tooltip_text()),
        };
        Self { icon, label }
    }

    pub(super) fn entries(self, status_window_available: bool) -> [MenuEntry; 3] {
        [
            MenuEntry::new(self.label, None, TrayIntent::None),
            open_status_window_entry(status_window_available),
            MenuEntry::new("退出托盘", None, TrayIntent::Quit),
        ]
    }
}

pub(super) fn heartbeat(freshness: PerceptionFreshness) -> HeartbeatBucket {
    match freshness {
        PerceptionFreshness::Recent => HeartbeatBucket::Fresh,
        PerceptionFreshness::Stale => HeartbeatBucket::Stale,
        PerceptionFreshness::Unknown => HeartbeatBucket::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PendingConfirmations;
    use cyberspine_ipc::ControlRevision;

    #[test]
    fn menu_keeps_missing_and_expired_values_honest() {
        use cyberspine_ipc::today::TodayFocus;

        let now = Instant::now();
        let mut read = StatusRead {
            started_at: now,
            evidence: StatusEvidence::Snapshot(current(
                ResidentBucket::Running,
                HeartbeatBucket::Fresh,
            )),
            control: None,
        };
        let missing = [
            "今日专注 暂无 · 最长一段 暂无",
            "最近判断 · 暂无",
            "状态 · 运行中",
        ];
        assert_eq!(read.info_lines(now, TodayStatus::default()), missing);

        read.control = Some(ControlStatus {
            revision: ControlRevision::new_instance().unwrap(),
            state: ControlState::Paused,
            heartbeat: PerceptionFreshness::Unknown,
        });
        let today = TodayStatus {
            focus: Some(TodayFocus {
                total_ms: 8_100_000,
                longest_ms: 2_880_000,
            }),
            ..Default::default()
        };
        assert_eq!(
            read.info_lines(now, today),
            [
                "今日专注 2小时15分 · 最长一段 48分",
                "最近判断 · 暂无",
                "状态 · 已暂停",
            ]
        );
        assert_eq!(
            read.info_lines(now + MAX_AGE, today),
            [missing[0], missing[1], "状态 · 暂无"]
        );
    }

    fn current(resident: ResidentBucket, heartbeat: HeartbeatBucket) -> ResidentStatusSnapshot {
        ResidentStatusSnapshot::Current {
            resident,
            heartbeat,
            draft: DraftBucket::Present,
            pending_reviews: Some(PendingConfirmations::One),
        }
    }

    #[test]
    fn launch_menu_uses_fresh_resident_connection_evidence() {
        use HeartbeatBucket as Heartbeat;
        use ResidentBucket as Resident;
        use ResidentStatusSnapshot as Snapshot;

        let now = Instant::now();
        for (evidence, age, expected) in [
            (
                StatusEvidence::Snapshot(Snapshot::Disconnected),
                Duration::ZERO,
                ("启动后台", true),
            ),
            (
                StatusEvidence::Snapshot(current(Resident::NotStarted, Heartbeat::Fresh)),
                Duration::ZERO,
                ("启动后台", true),
            ),
            (
                StatusEvidence::Snapshot(current(Resident::Running, Heartbeat::Fresh)),
                Duration::ZERO,
                ("后台已在运行", false),
            ),
            (
                StatusEvidence::Snapshot(current(Resident::Paused, Heartbeat::Stale)),
                Duration::ZERO,
                ("后台已在运行", false),
            ),
            (
                StatusEvidence::Snapshot(current(Resident::Running, Heartbeat::Stale)),
                Duration::ZERO,
                ("后台已在运行", false),
            ),
            (
                StatusEvidence::Ready,
                Duration::ZERO,
                ("后台已在运行", false),
            ),
            (
                StatusEvidence::Ready,
                MAX_AGE,
                ("启动后台（上次状态已过期）", false),
            ),
            (
                StatusEvidence::Snapshot(Snapshot::Unknown),
                Duration::ZERO,
                ("启动后台（等待状态）", false),
            ),
        ] {
            let read = StatusRead {
                evidence,
                started_at: now,
                control: None,
            };
            let availability = read.launch_availability(now + age);
            let mut launch = ResidentLaunch::<()>::Idle;
            assert_eq!(launch.entry(availability), expected);
            if !expected.1 {
                launch.begin(availability, || panic!("disabled entry launched a process"));
            }
        }
    }

    #[test]
    fn launch_keeps_ownership_after_connection_and_blocks_duplicates() {
        use LaunchAvailability::{Available, Connected, Stale};

        let mut launch = ResidentLaunch::Idle;
        launch.begin(Available, || Ok(()));
        launch.observe(Available);
        launch.observe(Stale);
        assert_eq!(launch.entry(Available), ("正在启动后台 · 等待连接", false));
        launch.begin(Available, || panic!("duplicate launch"));
        assert!(launch.child().is_some());

        launch.observe(Connected);
        assert_eq!(launch.entry(Connected), ("后台已在运行", false));
        launch.observe(Connected);
        assert!(launch.child().is_some());
        assert_eq!(launch.entry(Available), ("等待重新连接后台程序", false));
        launch.begin(Available, || {
            panic!("lost ownership after a disconnected read")
        });
    }

    #[test]
    fn spawn_failure_and_early_exit_offer_named_retry() {
        use LaunchAvailability::{Available, Connected};

        let mut launch = ResidentLaunch::Idle;
        launch.begin(Available, || {
            Err("重试启动后台（缺少同目录 cyberspine.exe）")
        });
        assert_eq!(
            launch.entry(Available),
            ("重试启动后台（缺少同目录 cyberspine.exe）", true)
        );

        launch.begin(Available, || Ok(()));
        launch.launcher_exited("重试启动后台（IPC 绑定失败）");
        assert_eq!(
            launch.entry(Available),
            ("重试启动后台（IPC 绑定失败）", true)
        );

        launch.observe(Connected);
        assert_eq!(
            launch.entry(Connected),
            ("重试启动后台（IPC 绑定失败）", false)
        );
        assert_eq!(
            launch.entry(Available),
            ("重试启动后台（IPC 绑定失败）", true)
        );
    }

    #[test]
    fn host_icon_tooltip_and_menu_follow_resident_evidence() {
        use HeartbeatBucket as Heartbeat;
        use ResidentBucket as Resident;
        use ResidentStatusSnapshot as Snapshot;

        for (snapshot, icon, label) in [
            (
                Snapshot::Unknown,
                HostIcon::Unavailable,
                "后台程序连接状态未知",
            ),
            (
                Snapshot::Disconnected,
                HostIcon::Unavailable,
                "后台暂不可用 · 未连接",
            ),
            (
                Snapshot::Stale,
                HostIcon::Unavailable,
                "后台暂不可用 · 上次状态已过期",
            ),
            (
                current(Resident::Running, Heartbeat::Fresh),
                HostIcon::Running,
                "运行中 · 有待确认",
            ),
            (
                current(Resident::Paused, Heartbeat::Stale),
                HostIcon::Paused,
                "已暂停",
            ),
            (
                current(Resident::Running, Heartbeat::Stale),
                HostIcon::Stale,
                "后台已连接 · 记录已有一段时间未更新",
            ),
            (
                current(Resident::Running, Heartbeat::Unknown),
                HostIcon::Connected,
                "后台已连接 · 暂无记录状态",
            ),
            (
                current(Resident::NotStarted, Heartbeat::Fresh),
                HostIcon::Unavailable,
                "后台程序未启动",
            ),
        ] {
            let view = HostView::from_snapshot(snapshot);
            assert_eq!(view, HostView { icon, label });
            for (available, open_label, open_intent) in [
                (true, "打开状态窗口", TrayIntent::OpenWindow),
                (
                    false,
                    "打开状态窗口（程序缺失或不可访问）",
                    TrayIntent::None,
                ),
            ] {
                assert_eq!(
                    view.entries(available),
                    [
                        MenuEntry::new(label, None, TrayIntent::None),
                        MenuEntry::new(open_label, None, open_intent),
                        MenuEntry::new("退出托盘", None, TrayIntent::Quit),
                    ]
                );
            }
        }
    }

    #[test]
    fn expiry_discards_old_details_and_only_a_current_reply_restores_them() {
        let started_at = Instant::now();
        let live = StatusRead {
            started_at,
            control: None,
            evidence: StatusEvidence::Snapshot(current(
                ResidentBucket::Running,
                HeartbeatBucket::Fresh,
            )),
        };
        let expires = live.expires_at().unwrap();
        assert_eq!(
            live.view_at(expires - Duration::from_millis(1)).icon,
            HostIcon::Running
        );
        assert_eq!(live.view_at(expires).label, "后台暂不可用 · 上次状态已过期");
        assert_eq!(
            live.control_entry(expires),
            ("暂停/恢复记录（后台程序状态已过期）", None)
        );

        let failed = StatusRead {
            started_at: expires,
            control: None,
            evidence: StatusEvidence::Snapshot(ResidentStatusSnapshot::Disconnected),
        };
        assert_eq!(failed.expires_at(), None);
        assert_eq!(failed.view_at(expires).icon, HostIcon::Unavailable);
        assert_eq!(
            failed.control_entry(expires),
            ("暂停/恢复记录（后台暂不可用）", None)
        );
        let recovered = StatusRead {
            started_at: expires,
            ..live
        };
        assert_eq!(recovered.view_at(expires).icon, HostIcon::Running);
    }

    #[test]
    fn pause_and_resume_follow_current_status_and_perception_evidence() {
        use HeartbeatBucket as Heartbeat;
        use ResidentBucket as Resident;

        let started_at = Instant::now();
        let read = |started_at, snapshot| StatusRead {
            started_at,
            evidence: StatusEvidence::Snapshot(snapshot),
            control: None,
        };
        let running = read(started_at, current(Resident::Running, Heartbeat::Fresh));
        assert_eq!(running.view_at(started_at).icon, HostIcon::Running);

        let paused_at = started_at + Duration::from_secs(1);
        let paused = read(paused_at, current(Resident::Paused, Heartbeat::Fresh));
        let expires = paused.expires_at().unwrap();
        for now in [paused_at, expires - Duration::from_millis(1)] {
            assert_eq!(
                paused.view_at(now),
                HostView {
                    icon: HostIcon::Paused,
                    label: "已暂停",
                }
            );
        }
        assert_eq!(paused.view_at(expires).icon, HostIcon::Unavailable);

        let resumed = read(expires, current(Resident::Running, Heartbeat::Stale));
        assert_eq!(
            resumed.view_at(expires).label,
            "后台已连接 · 记录已有一段时间未更新"
        );

        let fresh_at = expires + Duration::from_secs(1);
        let fresh = read(
            fresh_at,
            ResidentStatusSnapshot::Current {
                resident: Resident::Running,
                heartbeat: Heartbeat::Fresh,
                draft: DraftBucket::None,
                pending_reviews: Some(PendingConfirmations::None),
            },
        );
        assert_eq!(
            fresh.view_at(fresh_at),
            HostView {
                icon: HostIcon::Running,
                label: "运行中 · 暂无情况说明",
            }
        );
    }

    #[test]
    fn ready_probe_only_establishes_connection_and_still_expires() {
        let started_at = Instant::now();
        let read = StatusRead {
            started_at,
            control: None,
            evidence: StatusEvidence::Ready,
        };
        assert_eq!(
            read.view_at(started_at),
            HostView {
                icon: HostIcon::Connected,
                label: "后台已连接 · 状态不可用",
            }
        );
        assert_eq!(
            read.view_at(read.expires_at().unwrap()).icon,
            HostIcon::Unavailable
        );
    }
    #[test]
    fn control_menu_and_icon_follow_the_current_heartbeat() {
        let now = Instant::now();
        let mut revision = ControlRevision::new_instance().unwrap();
        for (state, heartbeat, icon, target) in [
            (
                ControlState::Running,
                PerceptionFreshness::Recent,
                HostIcon::Running,
                Some(ControlTarget::PauseFull),
            ),
            (
                ControlState::Pausing,
                PerceptionFreshness::Unknown,
                HostIcon::Connected,
                None,
            ),
            (
                ControlState::Paused,
                PerceptionFreshness::Unknown,
                HostIcon::Paused,
                Some(ControlTarget::Resume),
            ),
            (
                ControlState::Running,
                PerceptionFreshness::Unknown,
                HostIcon::Connected,
                Some(ControlTarget::PauseFull),
            ),
            (
                ControlState::Running,
                PerceptionFreshness::Recent,
                HostIcon::Running,
                Some(ControlTarget::PauseFull),
            ),
        ] {
            let read = StatusRead {
                started_at: now,
                evidence: StatusEvidence::Snapshot(current(
                    ResidentBucket::Running,
                    HeartbeatBucket::Fresh,
                )),
                control: Some(ControlStatus {
                    revision,
                    state,
                    heartbeat,
                }),
            };
            assert_eq!(read.view_at(now).icon, icon);
            assert_eq!(
                read.control_entry(now).1,
                target.map(|target| ControlRequest { revision, target })
            );
            assert_eq!(read.control_entry(read.expires_at().unwrap()).1, None);
            revision = revision.next();
        }
    }
}
