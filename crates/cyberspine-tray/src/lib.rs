//! Host-supplied menu state for the Windows notification area.

pub mod status;

use status::{DraftBucket, HeartbeatBucket, ResidentBucket, TooltipState};

#[cfg(any(windows, test))]
mod host;
#[cfg(windows)]
pub mod windows;

/// Host-supplied resident connection and sensing snapshot status.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TrayStatus {
    /// The host has no usable resident status yet.
    #[default]
    Unknown,
    /// The host knows that the resident connection is down.
    Disconnected,
    /// The host knows the resident has not started.
    NotStarted,
    /// The resident snapshot has expired.
    Stale,
    /// A fresh resident snapshot reports that sensing is running.
    Running,
    /// A fresh resident snapshot reports that sensing is paused.
    Paused,
}

/// The menu receives a bucket, so its snapshot never holds an exact count.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PendingConfirmations {
    #[default]
    None,
    One,
    /// The resident reported only a lower bound of two.
    TwoOrMore,
    TwoToNine,
    TenOrMore,
}

impl PendingConfirmations {
    pub const fn from_count(count: usize) -> Self {
        match count {
            0 => Self::None,
            1 => Self::One,
            2..=9 => Self::TwoToNine,
            _ => Self::TenOrMore,
        }
    }

    const fn label(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::One => Some("待确认 1 项"),
            Self::TwoOrMore => Some("待确认 2 项以上"),
            Self::TwoToNine => Some("待确认 2–9 项"),
            Self::TenOrMore => Some("待确认 10 项以上"),
        }
    }
}

/// Host-supplied evidence from the resident status read.
///
/// A failed read without a known connection state is `Unknown`. Once a
/// cached response expires, pass `Stale` in place of its old details.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResidentStatusSnapshot {
    #[default]
    Unknown,
    Disconnected,
    Stale,
    /// A current response. Perception freshness is independent of response age.
    Current {
        resident: ResidentBucket,
        heartbeat: HeartbeatBucket,
        draft: DraftBucket,
        /// Use `None` if the review count is unavailable, and
        /// `Some(PendingConfirmations::None)` for a confirmed zero.
        pending_reviews: Option<PendingConfirmations>,
    },
}

/// A request from the menu for the host to handle.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TrayIntent {
    #[default]
    None,
    Pause,
    Resume,
    OpenWindow,
    Quit,
}

/// Coarse operation requested of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayOutcome {
    NoOp,
    PauseSensing,
    ResumeSensing,
    OpenWindow,
    Quit,
}

impl TrayIntent {
    /// Resolves the intent without executing the operation.
    pub const fn outcome(self) -> TrayOutcome {
        match self {
            Self::None => TrayOutcome::NoOp,
            Self::Pause => TrayOutcome::PauseSensing,
            Self::Resume => TrayOutcome::ResumeSensing,
            Self::OpenWindow => TrayOutcome::OpenWindow,
            Self::Quit => TrayOutcome::Quit,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MenuEntry {
    pub label: &'static str,
    /// A plain menu entry has no check state.
    pub checked: Option<bool>,
    intent: TrayIntent,
}

impl MenuEntry {
    const fn new(label: &'static str, checked: Option<bool>, intent: TrayIntent) -> Self {
        Self {
            label,
            checked,
            intent,
        }
    }

    pub const fn enabled(self) -> bool {
        !matches!(self.intent, TrayIntent::None)
    }

    /// Returns the intent a click would emit. Disabled rows emit `None`.
    pub const fn intent(self) -> TrayIntent {
        self.intent
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TrayMenu {
    status: TrayStatus,
    draft: DraftBucket,
    pending: Option<PendingConfirmations>,
}

impl TrayMenu {
    pub const fn new(status: TrayStatus) -> Self {
        Self {
            status,
            draft: DraftBucket::Unknown,
            pending: None,
        }
    }

    /// Maps resident status to the menu snapshot used by the native adapter.
    pub const fn from_resident_status(snapshot: ResidentStatusSnapshot) -> Self {
        use ResidentStatusSnapshot as Snapshot;
        let (resident, heartbeat, draft, pending_reviews) = match snapshot {
            Snapshot::Unknown => return Self::new(TrayStatus::Unknown),
            Snapshot::Disconnected => return Self::new(TrayStatus::Disconnected),
            Snapshot::Stale => return Self::new(TrayStatus::Stale),
            Snapshot::Current {
                resident,
                heartbeat,
                draft,
                pending_reviews,
            } => (resident, heartbeat, draft, pending_reviews),
        };
        let status = match (resident, heartbeat) {
            (ResidentBucket::NotStarted, _) => TrayStatus::NotStarted,
            (ResidentBucket::Paused, _) | (ResidentBucket::Running, HeartbeatBucket::Paused) => {
                TrayStatus::Paused
            }
            (_, HeartbeatBucket::Stale) => TrayStatus::Stale,
            (ResidentBucket::Running, HeartbeatBucket::Fresh) => TrayStatus::Running,
            _ => TrayStatus::Unknown,
        };
        match status {
            TrayStatus::Running => Self {
                status,
                draft,
                pending: pending_reviews,
            },
            TrayStatus::Paused => Self {
                pending: pending_reviews,
                ..Self::new(status)
            },
            _ => Self::new(status),
        }
    }

    pub const fn with_pending_confirmations(mut self, pending: PendingConfirmations) -> Self {
        self.pending = Some(pending);
        self
    }

    const fn running_summary(self) -> TooltipState {
        match (self.draft, self.pending) {
            (DraftBucket::Present, _) => TooltipState::DraftPresent,
            (DraftBucket::None | DraftBucket::Expired, Some(PendingConfirmations::None)) => {
                TooltipState::FreshQuiet
            }
            _ => TooltipState::Running,
        }
    }

    /// Returns the hover text for this host-supplied snapshot.
    pub const fn tooltip_text(self) -> &'static str {
        let state = match self.status {
            TrayStatus::Unknown => TooltipState::Unknown,
            TrayStatus::Disconnected => TooltipState::Disconnected,
            TrayStatus::NotStarted => TooltipState::NotStarted,
            TrayStatus::Stale => TooltipState::Stale,
            TrayStatus::Paused => TooltipState::Paused,
            TrayStatus::Running => match self.pending {
                Some(pending) if pending.label().is_some() => TooltipState::PendingConfirmation,
                _ => self.running_summary(),
            },
        };
        state.text()
    }

    pub fn entries(self) -> impl Iterator<Item = MenuEntry> {
        let (status_label, sensing_checked, pause_label, pause_intent) = match self.status {
            TrayStatus::Unknown => ("状态未知", None, "暂停", TrayIntent::None),
            TrayStatus::Disconnected => ("未连接", None, "暂停", TrayIntent::None),
            TrayStatus::NotStarted => (
                TooltipState::NotStarted.text(),
                None,
                "暂停",
                TrayIntent::None,
            ),
            TrayStatus::Stale => ("状态已过期", None, "暂停", TrayIntent::None),
            TrayStatus::Running => (
                self.running_summary().text(),
                Some(true),
                "暂停",
                TrayIntent::Pause,
            ),
            TrayStatus::Paused => ("已暂停", Some(false), "恢复", TrayIntent::Resume),
        };
        let status = MenuEntry::new(status_label, sensing_checked, TrayIntent::None);
        let pending = self
            .pending
            .filter(|_| matches!(self.status, TrayStatus::Running | TrayStatus::Paused))
            .and_then(PendingConfirmations::label)
            .map(|label| MenuEntry::new(label, None, TrayIntent::None));

        std::iter::once(status).chain(pending).chain([
            MenuEntry::new(pause_label, None, pause_intent),
            MenuEntry::new("打开窗口", None, TrayIntent::OpenWindow),
            MenuEntry::new("退出", None, TrayIntent::Quit),
        ])
    }
}

/// Applies a host-supplied menu snapshot to the platform tray.
pub trait TrayAdapter {
    type Error;

    fn update_menu(&mut self, menu: TrayMenu) -> Result<(), Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_snapshot_projects_sensing_quiet_drafts_and_review_evidence() {
        use PendingConfirmations as Reviews;
        for (draft, pending_reviews, summary, tooltip, pending_label) in [
            (DraftBucket::Unknown, None, "感知中", "感知中", None),
            (
                DraftBucket::Unreadable,
                Some(Reviews::None),
                "感知中",
                "感知中",
                None,
            ),
            (DraftBucket::None, None, "感知中", "感知中", None),
            (
                DraftBucket::None,
                Some(Reviews::None),
                "感知中 · 无待看草案",
                "感知中 · 无待看草案",
                None,
            ),
            (
                DraftBucket::Expired,
                Some(Reviews::None),
                "感知中 · 无待看草案",
                "感知中 · 无待看草案",
                None,
            ),
            (
                DraftBucket::Present,
                None,
                "感知中 · 有待看草案",
                "感知中 · 有待看草案",
                None,
            ),
            (
                DraftBucket::Present,
                Some(Reviews::One),
                "感知中 · 有待看草案",
                "感知中 · 有待确认",
                Some("待确认 1 项"),
            ),
            (
                DraftBucket::None,
                Some(Reviews::TwoOrMore),
                "感知中",
                "感知中 · 有待确认",
                Some("待确认 2 项以上"),
            ),
        ] {
            let menu = TrayMenu::from_resident_status(ResidentStatusSnapshot::Current {
                resident: ResidentBucket::Running,
                heartbeat: HeartbeatBucket::Fresh,
                draft,
                pending_reviews,
            });
            assert_eq!(menu.tooltip_text(), tooltip);
            assert!((1..=16).contains(&tooltip.encode_utf16().count()));
            assert!(!tooltip.chars().any(char::is_control));
            let mut entries = menu.entries();
            assert_eq!(
                entries.next(),
                Some(MenuEntry::new(summary, Some(true), TrayIntent::None))
            );
            if let Some(label) = pending_label {
                assert_eq!(
                    entries.next(),
                    Some(MenuEntry::new(label, None, TrayIntent::None))
                );
            }
            assert_eq!(entries.next().unwrap().intent(), TrayIntent::Pause);
        }
    }

    #[test]
    fn resident_connection_and_freshness_override_old_or_unusable_details() {
        use ResidentStatusSnapshot as Snapshot;
        let current = |resident, heartbeat| Snapshot::Current {
            resident,
            heartbeat,
            draft: DraftBucket::Present,
            pending_reviews: Some(PendingConfirmations::TwoOrMore),
        };
        assert_eq!(
            TrayMenu::from_resident_status(current(
                ResidentBucket::Running,
                HeartbeatBucket::Fresh
            ))
            .tooltip_text(),
            "感知中 · 有待确认"
        );
        for (snapshot, tooltip, label) in [
            (Snapshot::Disconnected, "未连接", "未连接"),
            (Snapshot::Stale, "状态已过期", "状态已过期"),
            (Snapshot::Unknown, "感知状态未知", "状态未知"),
            (
                current(ResidentBucket::Running, HeartbeatBucket::Stale),
                "状态已过期",
                "状态已过期",
            ),
            (
                current(ResidentBucket::Running, HeartbeatBucket::Unknown),
                "感知状态未知",
                "状态未知",
            ),
            (
                current(ResidentBucket::Unknown, HeartbeatBucket::Fresh),
                "感知状态未知",
                "状态未知",
            ),
            (
                current(ResidentBucket::NotStarted, HeartbeatBucket::Fresh),
                "常驻服务未启动",
                "常驻服务未启动",
            ),
        ] {
            let menu = TrayMenu::from_resident_status(snapshot);
            assert_eq!(menu.tooltip_text(), tooltip);
            assert_eq!(
                menu.entries().collect::<Vec<_>>(),
                [
                    MenuEntry::new(label, None, TrayIntent::None),
                    MenuEntry::new("暂停", None, TrayIntent::None),
                    MenuEntry::new("打开窗口", None, TrayIntent::OpenWindow),
                    MenuEntry::new("退出", None, TrayIntent::Quit),
                ],
            );
        }
    }

    #[test]
    fn resident_pause_keeps_known_reviews_and_offers_resume() {
        let menu = TrayMenu::from_resident_status(ResidentStatusSnapshot::Current {
            resident: ResidentBucket::Paused,
            heartbeat: HeartbeatBucket::Stale,
            draft: DraftBucket::Present,
            pending_reviews: Some(PendingConfirmations::One),
        });
        assert_eq!(menu.tooltip_text(), "感知已暂停");
        assert_eq!(
            menu.entries().take(3).collect::<Vec<_>>(),
            [
                MenuEntry::new("已暂停", Some(false), TrayIntent::None),
                MenuEntry::new("待确认 1 项", None, TrayIntent::None),
                MenuEntry::new("恢复", None, TrayIntent::Resume),
            ],
        );
    }

    #[test]
    fn snapshot_tooltips_prioritize_connection_and_sensing() {
        assert_eq!(TrayMenu::default().tooltip_text(), "感知状态未知");
        for pending in [
            PendingConfirmations::None,
            PendingConfirmations::One,
            PendingConfirmations::TwoToNine,
            PendingConfirmations::TenOrMore,
        ] {
            let running = if pending == PendingConfirmations::None {
                "感知中"
            } else {
                "感知中 · 有待确认"
            };
            for (status, expected) in [
                (TrayStatus::Running, running),
                (TrayStatus::Paused, "感知已暂停"),
                (TrayStatus::Stale, "状态已过期"),
                (TrayStatus::Disconnected, "未连接"),
                (TrayStatus::Unknown, "感知状态未知"),
            ] {
                let tooltip = TrayMenu::new(status)
                    .with_pending_confirmations(pending)
                    .tooltip_text();
                assert_eq!(tooltip, expected, "{status:?}, {pending:?}");
                assert!((1..=16).contains(&tooltip.encode_utf16().count()));
                assert!(!tooltip.chars().any(char::is_control));
            }
        }
    }

    #[test]
    fn each_intent_maps_to_its_outcome() {
        for (intent, outcome) in [
            (TrayIntent::None, TrayOutcome::NoOp),
            (TrayIntent::Pause, TrayOutcome::PauseSensing),
            (TrayIntent::Resume, TrayOutcome::ResumeSensing),
            (TrayIntent::OpenWindow, TrayOutcome::OpenWindow),
            (TrayIntent::Quit, TrayOutcome::Quit),
        ] {
            assert_eq!(intent.outcome(), outcome);
        }
    }

    #[test]
    fn disconnected_menu_disables_sensing_actions() {
        assert_eq!(
            TrayMenu::new(TrayStatus::Disconnected)
                .entries()
                .map(|entry| (entry.label, entry.enabled(), entry.checked, entry.intent()))
                .collect::<Vec<_>>(),
            [
                ("未连接", false, None, TrayIntent::None),
                ("暂停", false, None, TrayIntent::None),
                ("打开窗口", true, None, TrayIntent::OpenWindow),
                ("退出", true, None, TrayIntent::Quit),
            ]
        );
    }

    #[test]
    fn unknown_and_stale_menus_report_status_and_disable_sensing_actions() {
        assert_eq!(TrayMenu::default(), TrayMenu::new(TrayStatus::Unknown));
        for (status, label) in [
            (TrayStatus::Unknown, "状态未知"),
            (TrayStatus::Stale, "状态已过期"),
        ] {
            let menu = TrayMenu::new(status).with_pending_confirmations(PendingConfirmations::One);
            assert_eq!(
                menu.entries()
                    .map(|entry| (entry.label, entry.enabled(), entry.checked, entry.intent()))
                    .collect::<Vec<_>>(),
                [
                    (label, false, None, TrayIntent::None),
                    ("暂停", false, None, TrayIntent::None),
                    ("打开窗口", true, None, TrayIntent::OpenWindow),
                    ("退出", true, None, TrayIntent::Quit),
                ]
            );
        }
    }

    #[test]
    fn running_menu_checks_sensing_and_offers_pause() {
        assert_eq!(
            TrayMenu::new(TrayStatus::Running)
                .entries()
                .map(|entry| (entry.label, entry.enabled(), entry.checked, entry.intent()))
                .collect::<Vec<_>>(),
            [
                ("感知中", false, Some(true), TrayIntent::None),
                ("暂停", true, None, TrayIntent::Pause),
                ("打开窗口", true, None, TrayIntent::OpenWindow),
                ("退出", true, None, TrayIntent::Quit),
            ]
        );
    }

    #[test]
    fn paused_menu_unchecks_sensing_and_only_offers_resume_for_sensing() {
        assert_eq!(
            TrayMenu::new(TrayStatus::Paused)
                .entries()
                .map(|entry| (entry.label, entry.enabled(), entry.checked, entry.intent()))
                .collect::<Vec<_>>(),
            [
                ("已暂停", false, Some(false), TrayIntent::None),
                ("恢复", true, None, TrayIntent::Resume),
                ("打开窗口", true, None, TrayIntent::OpenWindow),
                ("退出", true, None, TrayIntent::Quit),
            ]
        );
    }

    #[test]
    fn pending_confirmation_counts_map_to_read_only_buckets() {
        for (count, expected_label) in [
            (0, None),
            (1, Some("待确认 1 项")),
            (2, Some("待确认 2–9 项")),
            (9, Some("待确认 2–9 项")),
            (10, Some("待确认 10 项以上")),
            (usize::MAX, Some("待确认 10 项以上")),
        ] {
            let menu = TrayMenu::new(TrayStatus::Running)
                .with_pending_confirmations(PendingConfirmations::from_count(count));
            let mut entries = menu.entries().skip(1);
            if let Some(label) = expected_label {
                let pending = entries.next().unwrap();
                assert_eq!(pending.label, label);
                assert!(!pending.enabled());
                assert_eq!(pending.checked, None);
                assert_eq!(pending.intent(), TrayIntent::None);
            }
            assert_eq!(entries.next().unwrap().intent(), TrayIntent::Pause);
        }
    }

    #[test]
    fn pending_confirmation_does_not_replace_paused_status_or_resume_action() {
        let menu =
            TrayMenu::new(TrayStatus::Paused).with_pending_confirmations(PendingConfirmations::One);
        assert_eq!(
            menu.entries().map(|entry| entry.label).collect::<Vec<_>>(),
            ["已暂停", "待确认 1 项", "恢复", "打开窗口", "退出"]
        );
        assert_eq!(menu.entries().nth(2).unwrap().intent(), TrayIntent::Resume);
    }

    #[test]
    fn disconnected_menu_omits_an_unverifiable_pending_bucket() {
        let menu = TrayMenu::new(TrayStatus::Disconnected);
        let with_pending = menu.with_pending_confirmations(PendingConfirmations::TenOrMore);
        assert!(with_pending.entries().eq(menu.entries()));
    }
}
