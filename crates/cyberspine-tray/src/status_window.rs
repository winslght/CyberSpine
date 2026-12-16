#[cfg(any(feature = "native-tray", test))]
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
mod reading;
#[cfg(all(windows, feature = "native-tray"))]
pub(crate) use reading::{PublishedStatus, create_settings_event};
#[cfg(windows)]
pub use reading::{gpui_available, read_status_window, settings_event};
#[cfg(windows)]
mod settings;
#[cfg(windows)]
pub use settings::{WindowSettings, update_window_settings};

#[cfg(all(windows, feature = "native-tray"))]
pub(crate) const STATUS_WINDOW_SETTING: &str = "CYBERSPINE_TRAY_STATUS_WINDOW";

/// Values returned by the WinUI settings bridge. Zero means no tray reading.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusWindowReading {
    // Legacy values are still read from older Windows trays.
    #[cfg(windows)]
    DefaultGpui = 1,
    ExplicitWinUi = 2,
    #[cfg(windows)]
    InvalidSettingGpui = 3,
    #[cfg(windows)]
    DefaultGpuiMissing = 4,
    #[cfg(windows)]
    ExplicitWinUiMissing = 5,
    #[cfg(windows)]
    InvalidSettingGpuiMissing = 6,
    DefaultWinUi = 7,
    InvalidSettingWinUi = 8,
    ExplicitGpui = 9,
    ExplicitGpuiMissing = 10,
    WinUiMissingUseGpui = 11,
    WinUiFailedUseGpui = 12,
    WinUiMissingNoGpui = 13,
    WinUiFailedNoGpui = 14,
    ExplicitGpuiFailed = 15,
    #[cfg(any(windows, test))]
    OpeningDisabled = 16,
    #[cfg(any(windows, test))]
    SettingsUnreadable = 17,
}

#[cfg(any(feature = "native-tray", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowPreference {
    Default,
    WinUi,
    Gpui,
    Invalid,
    Disabled,
    Unreadable,
}

#[cfg(any(feature = "native-tray", test))]
impl WindowPreference {
    pub(crate) fn from_setting(setting: Option<&OsStr>) -> Self {
        match setting {
            None => Self::Default,
            Some(value) if value == "winui" => Self::WinUi,
            Some(value) if value == "gpui" => Self::Gpui,
            Some(_) => Self::Invalid,
        }
    }

    pub(crate) fn with_settings(self, settings: Option<(bool, u32)>) -> Self {
        match settings {
            Some((false, _)) => Self::Disabled,
            Some((true, 0)) => self,
            Some((true, 1)) => Self::WinUi,
            Some((true, 2)) => Self::Gpui,
            _ => Self::Unreadable,
        }
    }

    pub(crate) fn resolve(
        self,
        winui_present: bool,
        gpui_present: bool,
        winui_failed: bool,
        gpui_failed: bool,
    ) -> StatusWindowReading {
        use StatusWindowReading::*;

        let winui_choice = match self {
            Self::Default => DefaultWinUi,
            Self::WinUi => ExplicitWinUi,
            Self::Invalid => InvalidSettingWinUi,
            Self::Disabled => return OpeningDisabled,
            Self::Unreadable => return SettingsUnreadable,
            Self::Gpui => {
                return match (gpui_present, gpui_failed) {
                    (false, _) => ExplicitGpuiMissing,
                    (true, true) => ExplicitGpuiFailed,
                    (true, false) => ExplicitGpui,
                };
            }
        };
        match (winui_present, winui_failed, gpui_present && !gpui_failed) {
            (false, _, true) => WinUiMissingUseGpui,
            (false, _, false) => WinUiMissingNoGpui,
            (true, true, true) => WinUiFailedUseGpui,
            (true, true, false) => WinUiFailedNoGpui,
            (true, false, _) => winui_choice,
        }
    }
}

#[cfg(any(feature = "native-tray", test))]
impl StatusWindowReading {
    pub(crate) fn target(self) -> Option<StatusWindow> {
        use StatusWindowReading::*;

        match self {
            DefaultWinUi | ExplicitWinUi | InvalidSettingWinUi => Some(StatusWindow::WinUi),
            ExplicitGpui | WinUiMissingUseGpui | WinUiFailedUseGpui => Some(StatusWindow::Gpui),
            _ => None,
        }
    }
}

#[cfg(any(feature = "native-tray", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StatusWindow {
    Gpui,
    WinUi,
}

#[cfg(any(feature = "native-tray", test))]
impl StatusWindow {
    pub(crate) fn executable(self) -> &'static str {
        match self {
            Self::Gpui => "cyberspine-ui-preview.exe",
            Self::WinUi => "CyberSpine.exe",
        }
    }

    pub(crate) fn sibling_of(self, tray_image: &Path) -> PathBuf {
        tray_image.with_file_name(self.executable())
    }
}

#[cfg(any(feature = "native-tray", test))]
pub(crate) fn launch_command(image: &Path) -> Command {
    let mut command = Command::new(image);
    if let Some(directory) = image.parent() {
        command.current_dir(directory);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_and_settings_share_the_preference_and_availability_matrix() {
        use StatusWindow::{Gpui, WinUi};
        use StatusWindowReading::*;

        for (setting, winui, gpui, reading, target) in [
            (None, true, true, DefaultWinUi, Some(WinUi)),
            (Some("winui"), true, true, ExplicitWinUi, Some(WinUi)),
            (Some("gpui"), true, true, ExplicitGpui, Some(Gpui)),
            (None, false, true, WinUiMissingUseGpui, Some(Gpui)),
            (Some("winui"), false, true, WinUiMissingUseGpui, Some(Gpui)),
            (Some("gpui"), false, true, ExplicitGpui, Some(Gpui)),
            (Some("gpui"), true, false, ExplicitGpuiMissing, None),
            (Some("WinUI"), true, true, InvalidSettingWinUi, Some(WinUi)),
            (None, false, false, WinUiMissingNoGpui, None),
        ] {
            let preference = WindowPreference::from_setting(setting.map(OsStr::new));
            let decision = preference.resolve(winui, gpui, false, false);
            assert_eq!(decision, reading, "{setting:?}");
            assert_eq!(decision.target(), target, "{setting:?}");
        }
    }

    #[test]
    fn saved_choice_overrides_the_environment_and_disabling_blocks_every_launch() {
        use StatusWindowReading::*;
        use WindowPreference::Gpui;

        let inherited = Gpui;
        for (settings, expected) in [
            (Some((true, 0)), ExplicitGpui),
            (Some((true, 1)), ExplicitWinUi),
            (Some((true, 2)), ExplicitGpui),
            (Some((false, 0)), OpeningDisabled),
            (Some((false, 1)), OpeningDisabled),
            (Some((false, 2)), OpeningDisabled),
            (None, SettingsUnreadable),
        ] {
            let preference = inherited.with_settings(settings);
            assert_eq!(preference.resolve(true, true, false, false), expected);
            if matches!(expected, OpeningDisabled | SettingsUnreadable) {
                assert_eq!(preference.resolve(true, true, true, false), expected);
                assert!(expected.target().is_none());
            }
        }

        let prefer_winui = inherited.with_settings(Some((true, 1)));
        assert_eq!(
            prefer_winui.resolve(false, true, false, false),
            WinUiMissingUseGpui
        );
        let use_gpui = prefer_winui.with_settings(Some((true, 2)));
        assert_eq!(
            use_gpui.resolve(true, false, false, false),
            ExplicitGpuiMissing
        );
    }

    #[test]
    fn launch_failure_falls_back_without_changing_the_preference() {
        use StatusWindowReading::*;

        let preference = WindowPreference::from_setting(Some(OsStr::new("winui")));
        let failed = preference.resolve(true, true, true, false);
        assert_eq!(failed, WinUiFailedUseGpui);
        assert_eq!(failed.target(), Some(StatusWindow::Gpui));
        assert_eq!(
            preference.resolve(true, false, true, false),
            WinUiFailedNoGpui
        );
        assert_eq!(
            preference.resolve(true, true, true, true),
            WinUiFailedNoGpui
        );
        assert_eq!(
            preference.resolve(false, true, false, true),
            WinUiMissingNoGpui
        );
        assert_eq!(preference.resolve(true, true, false, false), ExplicitWinUi);

        let preference = WindowPreference::from_setting(Some(OsStr::new("gpui")));
        let failed = preference.resolve(true, true, false, true);
        assert_eq!(failed, ExplicitGpuiFailed);
        assert_eq!(failed.target(), None);
    }

    #[test]
    fn launch_targets_only_the_selected_sibling_without_arguments() {
        let tray = std::env::temp_dir()
            .join("CyberSpine with spaces")
            .join("cyberspine-tray.exe");
        for (window, executable) in [
            (StatusWindow::Gpui, "cyberspine-ui-preview.exe"),
            (StatusWindow::WinUi, "CyberSpine.exe"),
        ] {
            let image = window.sibling_of(&tray);
            let command = launch_command(&image);
            assert_eq!(command.get_program(), tray.with_file_name(executable));
            assert_eq!(command.get_current_dir(), tray.parent());
            assert_eq!(command.get_args().len(), 0);
            assert_eq!(command.get_envs().len(), 0);
        }
    }
}
