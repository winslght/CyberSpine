//! Host-supplied menu state for the Windows notification area.

pub mod status;

use status::TooltipState;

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
            Self::TwoToNine => Some("待确认 2–9 项"),
            Self::TenOrMore => Some("待确认 10 项以上"),
        }
    }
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
    pending: PendingConfirmations,
}

impl TrayMenu {
    pub const fn new(status: TrayStatus) -> Self {
        Self {
            status,
            pending: PendingConfirmations::None,
        }
    }

    pub const fn with_pending_confirmations(mut self, pending: PendingConfirmations) -> Self {
        self.pending = pending;
        self
    }

    /// Returns the hover text for this host-supplied snapshot.
    pub const fn tooltip_text(self) -> &'static str {
        let state = match self.status {
            TrayStatus::Unknown => TooltipState::Unknown,
            TrayStatus::Disconnected => TooltipState::Disconnected,
            TrayStatus::Stale => TooltipState::Stale,
            TrayStatus::Paused => TooltipState::Paused,
            TrayStatus::Running => match self.pending {
                PendingConfirmations::None => TooltipState::Running,
                PendingConfirmations::One
                | PendingConfirmations::TwoToNine
                | PendingConfirmations::TenOrMore => TooltipState::PendingConfirmation,
            },
        };
        state.text()
    }

    pub fn entries(self) -> impl Iterator<Item = MenuEntry> {
        let (status_label, sensing_checked, pause_label, pause_intent) = match self.status {
            TrayStatus::Unknown => ("状态未知", None, "暂停", TrayIntent::None),
            TrayStatus::Disconnected => ("未连接", None, "暂停", TrayIntent::None),
            TrayStatus::Stale => ("状态已过期", None, "暂停", TrayIntent::None),
            TrayStatus::Running => ("感知中", Some(true), "暂停", TrayIntent::Pause),
            TrayStatus::Paused => ("已暂停", Some(false), "恢复", TrayIntent::Resume),
        };
        let status = MenuEntry::new(status_label, sensing_checked, TrayIntent::None);
        let pending = match self.status {
            TrayStatus::Unknown | TrayStatus::Disconnected | TrayStatus::Stale => None,
            TrayStatus::Running | TrayStatus::Paused => self.pending.label(),
        }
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
