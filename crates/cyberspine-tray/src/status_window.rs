use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
pub(crate) const STATUS_WINDOW_SETTING: &str = "CYBERSPINE_TRAY_STATUS_WINDOW";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum StatusWindow {
    #[default]
    Gpui,
    WinUi,
}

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
