use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn requested_launcher(args: &[OsString]) -> io::Result<Option<&Path>> {
    match args {
        [] => Ok(None),
        [flag, path] if flag == "--launch-resident" && !path.is_empty() => {
            Ok(Some(Path::new(path)))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: cyberspine-tray [--launch-resident PATH]",
        )),
    }
}

pub(crate) fn sibling_launcher(tray: &Path) -> PathBuf {
    tray.with_file_name("cyberspine.exe")
}

fn launch_command(launcher: &Path) -> Command {
    let mut command = Command::new(launcher);
    command.arg("--launch");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(windows)]
pub(crate) fn start(requested: &Path) -> io::Result<std::process::Child> {
    use std::fs;

    let launcher = sibling_launcher(&std::env::current_exe()?);
    if !requested.is_absolute() || fs::canonicalize(requested)? != fs::canonicalize(&launcher)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Startup must target the sibling CyberSpine launcher",
        ));
    }
    launch_command(&launcher).spawn()
}

#[cfg(windows)]
pub(crate) fn claim_tray() -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::{os::windows::io::FromRawHandle, ptr};
    use windows_sys::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
            System::Threading::CreateMutexW,
        },
        w,
    };

    // SAFETY: default security attributes, no initial ownership, and a static NUL-terminated name.
    let handle = unsafe { CreateMutexW(ptr::null(), 0, w!("Local\\CyberSpine.Tray")) };
    let result = unsafe { GetLastError() };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    // SAFETY: transfer ownership of the newly opened handle exactly once.
    let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
    Ok((result != ERROR_ALREADY_EXISTS).then_some(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_invokes_only_the_formal_launcher_with_its_defaults() {
        let tray = Path::new("Install With Spaces").join("cyberspine-tray.exe");
        let launcher = sibling_launcher(&tray);
        let args = [
            "--launch-resident".into(),
            launcher.clone().into_os_string(),
        ];
        assert_eq!(requested_launcher(&args).unwrap(), Some(launcher.as_path()));
        let command = launch_command(&launcher);
        assert_eq!(command.get_program(), tray.with_file_name("cyberspine.exe"));
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--launch"]);
        assert!(requested_launcher(&[]).unwrap().is_none());
        assert!(requested_launcher(&["--launch-resident".into()]).is_err());
        assert!(
            requested_launcher(&[args[0].clone(), args[1].clone(), "--no-sense-idle".into()])
                .is_err()
        );
    }
}
