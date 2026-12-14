//! Portable status for a tray icon, tooltip or menu row.

const FRESH_DRAFT_LABEL: &str = "感知有更新 · 有待看草案";

pub(crate) enum TooltipState {
    NotStarted,
    Disconnected,
    Paused,
    Stale,
    Running,
    PendingConfirmation,
    DraftPresent,
    FreshQuiet,
    Unknown,
}

impl TooltipState {
    /// Returns a fixed, single-line tooltip of at most 16 UTF-16 code units.
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::NotStarted => "常驻服务未启动",
            Self::Disconnected => "常驻不可用 · 未连接",
            Self::Paused => "感知已暂停",
            Self::Stale => "状态已过期",
            Self::Running => "感知中",
            Self::PendingConfirmation => "感知中 · 有待确认",
            Self::DraftPresent => "感知中 · 有待看草案",
            Self::FreshQuiet => "感知中 · 无待看草案",
            Self::Unknown => "感知状态未知",
        }
    }
}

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
    /// Status label for the menu row.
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
                (Icon::DraftPresent, FRESH_DRAFT_LABEL)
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

    /// Returns a fixed, single-line tooltip of at most 16 UTF-16 code units.
    pub fn tooltip_text(self) -> &'static str {
        let state = match self.icon {
            TrayIconState::NotStarted => TooltipState::NotStarted,
            TrayIconState::Paused => TooltipState::Paused,
            TrayIconState::Stale => TooltipState::Stale,
            TrayIconState::FreshQuiet => TooltipState::FreshQuiet,
            // The draft icon can also accompany an unknown resident or heartbeat.
            TrayIconState::DraftPresent if self.label == FRESH_DRAFT_LABEL => {
                TooltipState::DraftPresent
            }
            TrayIconState::DraftPresent | TrayIconState::Unknown => TooltipState::Unknown,
        };
        state.text()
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

    #[test]
    fn tooltips_distinguish_lifecycle_and_fresh_statuses() {
        for (resident, heartbeat, draft, expected) in [
            (
                Resident::NotStarted,
                Heartbeat::Fresh,
                Draft::Present,
                "常驻服务未启动",
            ),
            (
                Resident::Paused,
                Heartbeat::Stale,
                Draft::Present,
                "感知已暂停",
            ),
            (
                Resident::Running,
                Heartbeat::Paused,
                Draft::Present,
                "感知已暂停",
            ),
            (
                Resident::Running,
                Heartbeat::Stale,
                Draft::Present,
                "状态已过期",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::None,
                "感知中 · 无待看草案",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Expired,
                "感知中 · 无待看草案",
            ),
            (
                Resident::Running,
                Heartbeat::Fresh,
                Draft::Present,
                "感知中 · 有待看草案",
            ),
        ] {
            let projection = TrayStatusProjection::project(heartbeat, draft, resident);
            assert_eq!(projection.tooltip_text(), expected);
        }
    }

    #[test]
    fn tooltips_report_unknown_even_when_a_draft_is_present() {
        for (resident, heartbeat, draft) in [
            (Resident::Unknown, Heartbeat::Unknown, Draft::Unknown),
            (Resident::Unknown, Heartbeat::Fresh, Draft::None),
            (Resident::Unknown, Heartbeat::Fresh, Draft::Present),
            (Resident::Running, Heartbeat::Unknown, Draft::None),
            (Resident::Running, Heartbeat::Unknown, Draft::Present),
            (Resident::Running, Heartbeat::Fresh, Draft::Unreadable),
            (Resident::Running, Heartbeat::Fresh, Draft::Unknown),
        ] {
            let projection = TrayStatusProjection::project(heartbeat, draft, resident);
            assert_eq!(projection.tooltip_text(), "感知状态未知");
        }
    }

    #[test]
    fn tooltip_ignores_unrecognized_label_text() {
        let projection = TrayStatusProjection {
            icon: Icon::DraftPresent,
            label: "Unrecognized projection label with extra detail",
        };
        assert_eq!(projection.tooltip_text(), "感知状态未知");
    }

    #[test]
    fn tooltips_are_short_single_lines_for_all_buckets() {
        for resident in [
            Resident::Running,
            Resident::Paused,
            Resident::NotStarted,
            Resident::Unknown,
        ] {
            for heartbeat in [
                Heartbeat::Fresh,
                Heartbeat::Stale,
                Heartbeat::Paused,
                Heartbeat::Unknown,
            ] {
                for draft in [
                    Draft::Present,
                    Draft::None,
                    Draft::Expired,
                    Draft::Unreadable,
                    Draft::Unknown,
                ] {
                    let tooltip =
                        TrayStatusProjection::project(heartbeat, draft, resident).tooltip_text();
                    assert!((1..=16).contains(&tooltip.encode_utf16().count()));
                    assert!(!tooltip.chars().any(char::is_control));
                }
            }
        }
    }
}
