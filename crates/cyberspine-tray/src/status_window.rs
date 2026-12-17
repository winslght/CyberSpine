#[cfg(any(feature = "native-tray", test))]
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
mod reading;
#[cfg(all(windows, feature = "native-tray"))]
pub(crate) use reading::{PublishedStatus, create_settings_event};
#[cfg(windows)]
pub use reading::{read_status_window, resident_launch_failed, settings_event};
mod settings;
#[cfg(windows)]
pub use settings::{WindowSettings, update_window_settings};

/// Values returned by the WinUI settings bridge. Zero means no tray reading.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusWindowReading {
    WinUiReady = 7,
    WinUiUnavailable = 13,
    WinUiFailed = 14,
    OpeningDisabled = 16,
    SettingsUnreadable = 17,
}

#[cfg(any(feature = "native-tray", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowOpening {
    Enabled,
    Disabled,
    Unreadable,
}

#[cfg(any(feature = "native-tray", test))]
impl WindowOpening {
    pub(crate) fn from_settings(settings: std::io::Result<settings::WindowSettings>) -> Self {
        match settings {
            Ok(settings) if settings.open => Self::Enabled,
            Ok(_) => Self::Disabled,
            Err(_) => Self::Unreadable,
        }
    }

    pub(crate) fn allows_opening(self) -> bool {
        self == Self::Enabled
    }

    pub(crate) fn reading(self, failure: Option<WindowFailure>) -> StatusWindowReading {
        use StatusWindowReading::*;

        match self {
            Self::Disabled => return OpeningDisabled,
            Self::Unreadable => return SettingsUnreadable,
            Self::Enabled => {}
        }
        match failure {
            Some(WindowFailure::Missing | WindowFailure::Unreadable) => WinUiUnavailable,
            Some(WindowFailure::Start | WindowFailure::Exited) => WinUiFailed,
            None => WinUiReady,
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
    fn disabled_or_unreadable_settings_block_opening() {
        use std::io::ErrorKind;

        for (settings, expected) in [
            (
                Ok(settings::WindowSettings { open: false }),
                StatusWindowReading::OpeningDisabled,
            ),
            (
                Err(ErrorKind::InvalidData.into()),
                StatusWindowReading::SettingsUnreadable,
            ),
        ] {
            let opening = WindowOpening::from_settings(settings);
            assert!(!opening.allows_opening());
            assert_eq!(opening.reading(None), expected);
            assert_eq!(opening.reading(Some(WindowFailure::Start)), expected);
        }
    }

    #[test]
    fn failures_tell_the_user_what_happened_and_how_to_retry() {
        use StatusWindowReading::*;

        let opening = WindowOpening::Enabled;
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
            assert_eq!(opening.reading(Some(failure)), reading);
            assert!(failure.menu_label().contains(menu));
            assert!(failure.message().contains(message));
        }
        assert!(opening.allows_opening());
        assert_eq!(opening.reading(None), WinUiReady);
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
