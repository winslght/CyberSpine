use std::time::{Duration, Instant};

use crate::{
    MenuEntry, ResidentStatusSnapshot, TrayIntent, TrayMenu, TrayStatus, open_status_window_entry,
};

const MAX_AGE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(super) struct StatusRead {
    pub(super) started_at: Instant,
    pub(super) evidence: StatusEvidence,
}

#[derive(Clone, Copy)]
pub(super) enum StatusEvidence {
    Snapshot(ResidentStatusSnapshot),
    Ready,
}

impl StatusRead {
    pub(super) fn expires_at(self) -> Option<Instant> {
        matches!(
            self.evidence,
            StatusEvidence::Ready
                | StatusEvidence::Snapshot(ResidentStatusSnapshot::Current { .. })
        )
        .then(|| self.started_at + MAX_AGE)
    }

    pub(super) fn view_at(self, now: Instant) -> HostView {
        if self.expires_at().is_some_and(|expires| now >= expires) {
            return HostView::from_snapshot(ResidentStatusSnapshot::Stale);
        }
        match self.evidence {
            StatusEvidence::Snapshot(snapshot) => HostView::from_snapshot(snapshot),
            StatusEvidence::Ready => HostView {
                icon: HostIcon::Connected,
                label: "常驻已连接 · 状态不可用",
            },
        }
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
            // The status reply reports the resident lifecycle only. It has no
            // acknowledgement that every sampler or provider has quiesced.
            TrayStatus::Paused => (HostIcon::Paused, "常驻报告暂停"),
            TrayStatus::Stale if current => (HostIcon::Stale, "常驻已连接 · 感知过期"),
            TrayStatus::Stale => (HostIcon::Stale, menu.tooltip_text()),
            TrayStatus::Unknown if current => (HostIcon::Connected, "常驻已连接 · 感知未知"),
            TrayStatus::Unknown => (HostIcon::Unavailable, "常驻状态不可用"),
            TrayStatus::Disconnected => (HostIcon::Unavailable, "常驻未连接"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PendingConfirmations,
        status::{DraftBucket, HeartbeatBucket, ResidentBucket},
    };

    fn current(resident: ResidentBucket, heartbeat: HeartbeatBucket) -> ResidentStatusSnapshot {
        ResidentStatusSnapshot::Current {
            resident,
            heartbeat,
            draft: DraftBucket::Present,
            pending_reviews: Some(PendingConfirmations::One),
        }
    }

    #[test]
    fn host_icon_tooltip_and_menu_follow_resident_evidence() {
        use HeartbeatBucket as Heartbeat;
        use ResidentBucket as Resident;
        use ResidentStatusSnapshot as Snapshot;

        for (snapshot, icon, label) in [
            (Snapshot::Unknown, HostIcon::Unavailable, "常驻状态不可用"),
            (Snapshot::Disconnected, HostIcon::Unavailable, "常驻未连接"),
            (Snapshot::Stale, HostIcon::Stale, "状态已过期"),
            (
                current(Resident::Running, Heartbeat::Fresh),
                HostIcon::Running,
                "感知中 · 有待确认",
            ),
            (
                current(Resident::Paused, Heartbeat::Stale),
                HostIcon::Paused,
                "常驻报告暂停",
            ),
            (
                current(Resident::Running, Heartbeat::Stale),
                HostIcon::Stale,
                "常驻已连接 · 感知过期",
            ),
            (
                current(Resident::Running, Heartbeat::Unknown),
                HostIcon::Connected,
                "常驻已连接 · 感知未知",
            ),
            (
                current(Resident::NotStarted, Heartbeat::Fresh),
                HostIcon::Unavailable,
                "常驻服务未启动",
            ),
        ] {
            let view = HostView::from_snapshot(snapshot);
            assert_eq!(view, HostView { icon, label });
            // The exact list omits pause/resume as there is no authenticated
            // sensing control method in IPC Server::authorize for Role::Ui.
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
        assert_eq!(live.view_at(expires).label, "状态已过期");

        let failed = StatusRead {
            started_at: expires,
            evidence: StatusEvidence::Snapshot(ResidentStatusSnapshot::Unknown),
        };
        assert_eq!(failed.expires_at(), None);
        assert_eq!(failed.view_at(expires).icon, HostIcon::Unavailable);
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
                    label: "常驻报告暂停",
                }
            );
        }
        assert_eq!(paused.view_at(expires).icon, HostIcon::Stale);

        let resumed = read(expires, current(Resident::Running, Heartbeat::Stale));
        assert_eq!(resumed.view_at(expires).label, "常驻已连接 · 感知过期");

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
                label: "感知中 · 无待看草案",
            }
        );
    }

    #[test]
    fn ready_probe_only_establishes_connection_and_still_expires() {
        let started_at = Instant::now();
        let read = StatusRead {
            started_at,
            evidence: StatusEvidence::Ready,
        };
        assert_eq!(
            read.view_at(started_at),
            HostView {
                icon: HostIcon::Connected,
                label: "常驻已连接 · 状态不可用",
            }
        );
        assert_eq!(
            read.view_at(read.expires_at().unwrap()).icon,
            HostIcon::Stale
        );
    }
}
