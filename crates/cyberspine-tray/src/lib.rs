//! Menu state for the Windows notification area spike.

#[cfg(windows)]
pub mod windows;

/// Coarse status supplied by the host.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TrayStatus {
    #[default]
    Disconnected,
    Running,
    Paused,
}

/// A request from the menu for the host to handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayIntent {
    Pause,
    Resume,
    OpenWindow,
    Quit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MenuEntry {
    pub label: &'static str,
    /// Entries without an intent are disabled.
    pub intent: Option<TrayIntent>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TrayMenu {
    status: TrayStatus,
}

impl TrayMenu {
    pub const fn new(status: TrayStatus) -> Self {
        Self { status }
    }

    pub fn entries(self) -> [MenuEntry; 4] {
        let (status_label, pause_label, pause_intent) = match self.status {
            TrayStatus::Disconnected => ("未连接", "暂停", None),
            TrayStatus::Running => ("运行中", "暂停", Some(TrayIntent::Pause)),
            TrayStatus::Paused => ("已暂停", "恢复", Some(TrayIntent::Resume)),
        };

        [
            MenuEntry {
                label: status_label,
                intent: None,
            },
            MenuEntry {
                label: pause_label,
                intent: pause_intent,
            },
            MenuEntry {
                label: "打开窗口",
                intent: Some(TrayIntent::OpenWindow),
            },
            MenuEntry {
                label: "退出",
                intent: Some(TrayIntent::Quit),
            },
        ]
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
    fn default_menu_reports_disconnected_and_disables_pause() {
        let entries = TrayMenu::default().entries();
        assert_eq!(
            entries.map(|entry| (entry.label, entry.intent)),
            [
                ("未连接", None),
                ("暂停", None),
                ("打开窗口", Some(TrayIntent::OpenWindow)),
                ("退出", Some(TrayIntent::Quit)),
            ]
        );
    }

    #[test]
    fn running_status_offers_pause() {
        let [status, pause, ..] = TrayMenu::new(TrayStatus::Running).entries();
        assert_eq!((status.label, status.intent), ("运行中", None));
        assert_eq!(
            (pause.label, pause.intent),
            ("暂停", Some(TrayIntent::Pause))
        );
    }

    #[test]
    fn paused_status_offers_resume() {
        let [status, resume, ..] = TrayMenu::new(TrayStatus::Paused).entries();
        assert_eq!((status.label, status.intent), ("已暂停", None));
        assert_eq!(
            (resume.label, resume.intent),
            ("恢复", Some(TrayIntent::Resume))
        );
    }
}
