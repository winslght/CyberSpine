#[cfg(any(feature = "native-tray", test))]
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
mod reading;
#[cfg(all(windows, feature = "native-tray"))]
pub(crate) use reading::PublishedStatus;
#[cfg(windows)]
pub use reading::read_status_window;

#[cfg(all(windows, feature = "native-tray"))]
pub(crate) const STATUS_WINDOW_SETTING: &str = "CYBERSPINE_TRAY_STATUS_WINDOW";

/// Values returned by the WinUI settings bridge. Zero means no tray reading.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusWindowReading {
    DefaultGpui = 1,
    ExplicitWinUi = 2,
    InvalidSettingGpui = 3,
    DefaultGpuiMissing = 4,
    ExplicitWinUiMissing = 5,
    InvalidSettingGpuiMissing = 6,
}

#[cfg(any(feature = "native-tray", test))]
impl StatusWindowReading {
    pub(crate) fn from_check(selection: &io::Result<StatusWindow>, available: bool) -> Self {
        match (selection, available) {
            (Ok(StatusWindow::Gpui), true) => Self::DefaultGpui,
            (Ok(StatusWindow::WinUi), true) => Self::ExplicitWinUi,
            (Err(_), true) => Self::InvalidSettingGpui,
            (Ok(StatusWindow::Gpui), false) => Self::DefaultGpuiMissing,
            (Ok(StatusWindow::WinUi), false) => Self::ExplicitWinUiMissing,
            (Err(_), false) => Self::InvalidSettingGpuiMissing,
        }
    }
}

#[cfg(any(feature = "native-tray", test))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StatusWindow {
    #[default]
    Gpui,
    WinUi,
}

#[cfg(any(feature = "native-tray", test))]
impl StatusWindow {
    pub(crate) fn from_setting(setting: Option<&OsStr>) -> io::Result<Self> {
        match setting {
            None => Ok(Self::default()),
            Some(setting) if setting == "winui" => Ok(Self::WinUi),
            Some(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    pub(crate) fn executable(self) -> &'static str {
        match self {
            Self::Gpui => "cyberspine-ui-preview.exe",
            Self::WinUi => "CyberSpine.WinUI.exe",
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
    fn only_the_exact_opt_in_selects_winui() {
        assert_eq!(
            StatusWindow::from_setting(None).unwrap(),
            StatusWindow::Gpui
        );
        assert_eq!(
            StatusWindow::from_setting(Some(OsStr::new("winui"))).unwrap(),
            StatusWindow::WinUi
        );
        for value in ["", "WinUI", "winui ", "other.exe"] {
            let error = StatusWindow::from_setting(Some(OsStr::new(value))).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn reading_reports_the_selected_window_and_its_availability() {
        use StatusWindowReading::*;

        for (setting, present, missing) in [
            (None, DefaultGpui, DefaultGpuiMissing),
            (Some("winui"), ExplicitWinUi, ExplicitWinUiMissing),
            (Some("WinUI"), InvalidSettingGpui, InvalidSettingGpuiMissing),
        ] {
            let selection = StatusWindow::from_setting(setting.map(OsStr::new));
            assert_eq!(StatusWindowReading::from_check(&selection, true), present);
            assert_eq!(StatusWindowReading::from_check(&selection, false), missing);
        }
    }

    #[test]
    fn launch_targets_only_the_selected_sibling_without_arguments() {
        let tray = std::env::temp_dir()
            .join("CyberSpine with spaces")
            .join("cyberspine-tray.exe");
        for (window, executable) in [
            (StatusWindow::default(), "cyberspine-ui-preview.exe"),
            (StatusWindow::WinUi, "CyberSpine.WinUI.exe"),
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
