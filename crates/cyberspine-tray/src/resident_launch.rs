use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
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

pub(crate) fn validate_requested(
    args: &[OsString],
    sibling: &Path,
    canonicalize: impl Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<()> {
    if let Some(requested) = requested_launcher(args)?
        && (!requested.is_absolute() || canonicalize(requested)? != canonicalize(sibling)?)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Startup must target the sibling CyberSpine launcher",
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn claim_tray() -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    claim(windows_sys::w!("Local\\CyberSpine.Tray"))
}

#[cfg(windows)]
fn claim(name: *const u16) -> io::Result<Option<std::os::windows::io::OwnedHandle>> {
    use std::{os::windows::io::FromRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };

    // SAFETY: default security attributes, no initial ownership, and a static NUL-terminated name.
    let handle = unsafe { CreateMutexW(ptr::null(), 0, name) };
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
    fn startup_uses_the_sibling_for_no_args_and_existing_run_entries() {
        let tray = std::env::temp_dir()
            .join("Install With Spaces")
            .join("cyberspine-tray.exe");
        let launcher = sibling_launcher(&tray);
        let args = [
            "--launch-resident".into(),
            launcher.clone().into_os_string(),
        ];
        assert_eq!(launcher, tray.with_file_name("cyberspine.exe"));
        assert!(validate_requested(&[], &launcher, |_| panic!("no path to check")).is_ok());
        assert!(validate_requested(&args, &launcher, |p| Ok(p.to_owned())).is_ok());
        for invalid in [
            vec!["--launch-resident".into(), "cyberspine.exe".into()],
            vec![
                "--launch-resident".into(),
                tray.with_file_name("other.exe").into_os_string(),
            ],
            vec![args[0].clone(), args[1].clone(), "--no-sense-idle".into()],
        ] {
            assert!(validate_requested(&invalid, &launcher, |p| Ok(p.to_owned())).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn tray_claim_is_exclusive_until_the_owner_handle_closes() {
        let name: Vec<u16> = format!(r"Local\CyberSpine.Tray.Test.{}", std::process::id())
            .encode_utf16()
            .chain([0])
            .collect();
        let owner = claim(name.as_ptr()).unwrap().unwrap();
        assert!(claim(name.as_ptr()).unwrap().is_none());
        drop(owner);
        assert!(claim(name.as_ptr()).unwrap().is_some());
    }
}
