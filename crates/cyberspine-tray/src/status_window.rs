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
pub use reading::{read_status_window, resident_launch_failed, settings_event};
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
    #[cfg(windows)]
    ExplicitGpui = 9,
    #[cfg(windows)]
    ExplicitGpuiMissing = 10,
    #[cfg(windows)]
    WinUiMissingUseGpui = 11,
    #[cfg(windows)]
    WinUiFailedUseGpui = 12,
    WinUiUnavailable = 13,
    WinUiFailed = 14,
    #[cfg(windows)]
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
    Invalid,
    Disabled,
    Unreadable,
}

#[cfg(any(feature = "native-tray", test))]
impl WindowPreference {
    pub(crate) fn from_setting(setting: Option<&OsStr>) -> Self {
        match setting {
            None => Self::Default,
            Some(value) if value == "winui" || value == "gpui" => Self::WinUi,
            Some(_) => Self::Invalid,
        }
    }

    pub(crate) fn with_settings(self, settings: Option<(bool, u32)>) -> Self {
        match settings {
            Some((false, _)) => Self::Disabled,
            Some((true, 0)) => self,
            Some((true, 1 | 2)) => Self::WinUi,
            _ => Self::Unreadable,
        }
    }

    pub(crate) fn allows_opening(self) -> bool {
        !matches!(self, Self::Disabled | Self::Unreadable)
    }

    pub(crate) fn reading(self, failure: Option<WindowFailure>) -> StatusWindowReading {
        use StatusWindowReading::*;

        let ready = match self {
            Self::Default => DefaultWinUi,
            Self::WinUi => ExplicitWinUi,
            Self::Invalid => InvalidSettingWinUi,
            Self::Disabled => return OpeningDisabled,
            Self::Unreadable => return SettingsUnreadable,
        };
        match failure {
            Some(WindowFailure::Missing | WindowFailure::Unreadable) => WinUiUnavailable,
            Some(WindowFailure::Start | WindowFailure::Exited) => WinUiFailed,
            None => ready,
        }
    }
}

#[cfg(any(feature = "native-tray", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowFailure {
    Missing,
    Unreadable,
    Start,
    Exited,
}

#[cfg(any(feature = "native-tray", test))]
impl WindowFailure {
    pub(crate) fn menu_label(self) -> &'static str {
        match self {
            Self::Missing => "重试打开窗口（缺少窗口程序）",
            Self::Unreadable => "重试打开窗口（无法读取窗口程序）",
            Self::Start => "重试打开窗口（启动失败）",
            Self::Exited => "重试打开窗口（窗口意外关闭）",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Missing => {
                "找不到窗口程序。请把 CyberSpine 的压缩包完整解压到一个文件夹，再从那里打开。"
            }
            Self::Unreadable => {
                "无法读取窗口程序。请确认你能打开 CyberSpine 所在的文件夹，或把压缩包完整解压到可访问的文件夹后再打开。"
            }
            Self::Start => "窗口程序启动失败。请从托盘重试。如果还是打不开，请查看下面的日志。",
            Self::Exited => "窗口意外关闭了。请从托盘重新打开。如果再次关闭，请查看下面的日志。",
        }
    }
}

#[cfg(any(feature = "native-tray", test))]
pub(crate) const WINDOW_EXECUTABLE: &str = "CyberSpine.exe";

#[cfg(any(feature = "native-tray", test))]
pub(crate) fn window_image(tray_image: &Path) -> PathBuf {
    tray_image.with_file_name(WINDOW_EXECUTABLE)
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
    fn legacy_saved_choice_and_environment_open_winui() {
        use StatusWindowReading::*;

        for (setting, choice, expected) in [
            (None, 0, DefaultWinUi),
            (Some("winui"), 1, ExplicitWinUi),
            (Some("gpui"), 0, ExplicitWinUi),
            (None, 2, ExplicitWinUi),
            (Some("invalid"), 2, ExplicitWinUi),
            (Some("invalid"), 0, InvalidSettingWinUi),
        ] {
            let preference = WindowPreference::from_setting(setting.map(OsStr::new))
                .with_settings(Some((true, choice)));
            assert!(preference.allows_opening());
            assert_eq!(preference.reading(None), expected, "{setting:?}, {choice}");
        }
    }

    #[test]
    fn disabled_or_unreadable_settings_block_opening() {
        let inherited = WindowPreference::from_setting(Some(OsStr::new("gpui")));
        for (settings, expected) in [
            (Some((false, 0)), StatusWindowReading::OpeningDisabled),
            (Some((false, 1)), StatusWindowReading::OpeningDisabled),
            (Some((false, 2)), StatusWindowReading::OpeningDisabled),
            (Some((true, 3)), StatusWindowReading::SettingsUnreadable),
            (None, StatusWindowReading::SettingsUnreadable),
        ] {
            let preference = inherited.with_settings(settings);
            assert!(!preference.allows_opening());
            assert_eq!(preference.reading(None), expected);
            assert_eq!(preference.reading(Some(WindowFailure::Start)), expected);
        }
    }

    #[test]
    fn failures_tell_the_user_what_happened_and_how_to_retry() {
        use StatusWindowReading::*;

        let preference = WindowPreference::from_setting(Some(OsStr::new("gpui")));
        for (failure, reading, menu, message) in [
            (
                WindowFailure::Missing,
                WinUiUnavailable,
                "缺少窗口程序",
                "完整解压",
            ),
            (
                WindowFailure::Unreadable,
                WinUiUnavailable,
                "无法读取窗口程序",
                "可访问的文件夹",
            ),
            (
                WindowFailure::Start,
                WinUiFailed,
                "启动失败",
                "请从托盘重试",
            ),
            (
                WindowFailure::Exited,
                WinUiFailed,
                "窗口意外关闭",
                "请从托盘重新打开",
            ),
        ] {
            assert_eq!(preference.reading(Some(failure)), reading);
            assert!(failure.menu_label().contains(menu));
            assert!(failure.message().contains(message));
        }
        assert!(preference.allows_opening());
        assert_eq!(preference.reading(None), ExplicitWinUi);
    }

    #[test]
    fn launch_targets_only_the_winui_sibling_without_arguments() {
        let tray = std::env::temp_dir()
            .join("CyberSpine with spaces")
            .join("cyberspine-tray.exe");
        let image = window_image(&tray);
        let command = launch_command(&image);
        assert_eq!(command.get_program(), tray.with_file_name("CyberSpine.exe"));
        assert_eq!(command.get_current_dir(), tray.parent());
        assert_eq!(command.get_args().len(), 0);
        assert_eq!(command.get_envs().len(), 0);
    }
}
