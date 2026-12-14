use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn sibling_of(tray_image: &Path) -> PathBuf {
    tray_image.with_file_name("cyberspine-ui-preview.exe")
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
    fn launch_targets_the_sibling_executable_directly_without_arguments() {
        let tray = std::env::temp_dir()
            .join("CyberSpine with spaces")
            .join("cyberspine-tray.exe");
        let image = sibling_of(&tray);
        let command = launch_command(&image);
        assert_eq!(
            command.get_program(),
            tray.parent().unwrap().join("cyberspine-ui-preview.exe")
        );
        assert_eq!(command.get_current_dir(), tray.parent());
        assert_eq!(command.get_args().len(), 0);
        assert_eq!(command.get_envs().len(), 0);
    }
}
