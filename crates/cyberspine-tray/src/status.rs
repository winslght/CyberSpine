//! Portable status for a tray icon, tooltip or menu row.

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HeartbeatBucket {
    Fresh,
    Stale,
    Paused,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DraftBucket {
    Present,
    None,
    Expired,
    Unreadable,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResidentBucket {
    Running,
    Paused,
    NotStarted,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayIconState {
    NotStarted,
    Paused,
    Stale,
    DraftPresent,
    FreshQuiet,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrayStatusProjection {
    pub icon: TrayIconState,
    /// Shared label for the tooltip and the status menu row.
    pub label: &'static str,
}

impl TrayStatusProjection {
    /// Known lifecycle and stale states take priority over draft availability.
    pub const fn project(
        heartbeat: HeartbeatBucket,
        draft: DraftBucket,
        resident: ResidentBucket,
    ) -> Self {
        use DraftBucket as Draft;
        use HeartbeatBucket as Heartbeat;
        use ResidentBucket as Resident;
        use TrayIconState as Icon;

        let (icon, label) = match (resident, heartbeat, draft) {
            (Resident::NotStarted, _, _) => (Icon::NotStarted, "常驻服务未启动"),
            (Resident::Paused, _, _) | (_, Heartbeat::Paused, _) => (Icon::Paused, "感知已暂停"),
            (_, Heartbeat::Stale, _) => (Icon::Stale, "感知已有一段时间未更新"),
            (Resident::Running, Heartbeat::Fresh, Draft::Present) => {
                (Icon::DraftPresent, "感知有更新 · 有待看草案")
            }
            (_, _, Draft::Present) => (Icon::DraftPresent, "感知状态未知 · 有待看草案"),
            (Resident::Running, Heartbeat::Fresh, Draft::None) => {
                (Icon::FreshQuiet, "感知有更新 · 无待看草案")
            }
            (Resident::Running, Heartbeat::Fresh, Draft::Expired) => {
                (Icon::FreshQuiet, "感知有更新 · 草案已过期")
            }
            (Resident::Running, Heartbeat::Fresh, Draft::Unreadable) => {
                (Icon::Unknown, "感知有更新 · 草案暂不可读")
            }
            (Resident::Running, Heartbeat::Fresh, Draft::Unknown) => {
                (Icon::Unknown, "感知有更新 · 草案状态未知")
            }
            _ => (Icon::Unknown, "感知状态未知"),
        };
        Self { icon, label }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DraftBucket as Draft, HeartbeatBucket as Heartbeat, ResidentBucket as Resident,
        TrayIconState as Icon, TrayStatusProjection,
    };

    #[test]
    fn known_buckets_follow_status_priority() {
        for (resident, heartbeat, draft, icon, label) in [
            (
                Resident::NotStarted,
                Heartbeat::Paused,
                Draft::Present,
                Icon::NotStarted,
                "常驻服务未启动",
            ),
            (
                Resident::Paused,
                Heartbeat::Stale,
                Draft::Present,
                Icon::Paused,
                "感知已暂停",
            ),
            (
                Resident::Running,
                Heartbeat::Stale,
                Draft::Present,
                Icon::Stale,
                "感知已有一段时间未更新",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Present,
                Icon::DraftPresent,
                "感知有更新 · 有待看草案",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::None,
                Icon::FreshQuiet,
                "感知有更新 · 无待看草案",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Expired,
                Icon::FreshQuiet,
                "感知有更新 · 草案已过期",
            ),
        ] {
            assert_eq!(
                TrayStatusProjection::project(heartbeat, draft, resident),
                TrayStatusProjection { icon, label },
                "{resident:?}, {heartbeat:?}, {draft:?}",
            );
        }
    }

    #[test]
    fn missing_buckets_keep_uncertainty_visible() {
        for (resident, heartbeat, draft, icon, label) in [
            (
                Resident::default(),
                Heartbeat::default(),
                Draft::default(),
                Icon::Unknown,
                "感知状态未知",
            ),
            (
                Resident::Unknown,
                Heartbeat::Fresh,
                Draft::None,
                Icon::Unknown,
                "感知状态未知",
            ),
            (
                Resident::Running,
                Heartbeat::Unknown,
                Draft::None,
                Icon::Unknown,
                "感知状态未知",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Unknown,
                Icon::Unknown,
                "感知有更新 · 草案状态未知",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Unreadable,
                Icon::Unknown,
                "感知有更新 · 草案暂不可读",
            ),
            (
                Resident::Running,
                Heartbeat::Unknown,
                Draft::Present,
                Icon::DraftPresent,
                "感知状态未知 · 有待看草案",
            ),
            (
                Resident::Unknown,
                Heartbeat::Fresh,
                Draft::Present,
                Icon::DraftPresent,
                "感知状态未知 · 有待看草案",
            ),
        ] {
            assert_eq!(
                TrayStatusProjection::project(heartbeat, draft, resident),
                TrayStatusProjection { icon, label },
                "{resident:?}, {heartbeat:?}, {draft:?}",
            );
        }
    }

    #[test]
    fn paused_stale_and_unreported_resident_have_distinct_icons() {
        let icons = [Heartbeat::Paused, Heartbeat::Stale, Heartbeat::Unknown].map(|heartbeat| {
            TrayStatusProjection::project(heartbeat, Draft::Unknown, Resident::Unknown).icon
        });
        assert_eq!(icons, [Icon::Paused, Icon::Stale, Icon::Unknown]);
    }
}
