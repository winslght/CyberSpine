use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::Command,
};

const USAGE: &str = "Usage: cyberspine-tray.exe [--launch-resident PATH] [--sense-foreground|--no-sense-foreground] [--sense-wifi|--no-sense-wifi] [--sense-power|--no-sense-power] [--approve-deepseek-judgement AVAILABILITY] [--workspace LABEL ABS_DIR]\nAVAILABILITY: observed, temporarily_unavailable, or unavailable";

pub(crate) struct StartupArgs<'a> {
    launcher: Option<&'a Path>,
    pub(crate) resident: Vec<&'a OsStr>,
}

impl<'a> StartupArgs<'a> {
    pub(crate) fn parse(mut args: &'a [OsString]) -> io::Result<Self> {
        let mut startup = Self {
            launcher: None,
            resident: Vec::new(),
        };
        let mut judgement = false;
        let mut workspace = false;
        let mut foreground_set = false;
        let mut sense_wifi = false;
        let mut sense_power = false;
        while let Some(flag) = args.first() {
            let count = match (flag.to_str(), args) {
                (Some("--launch-resident"), [_, path, ..])
                    if startup.launcher.is_none() && !path.is_empty() =>
                {
                    startup.launcher = Some(Path::new(path));
                    args = &args[2..];
                    continue;
                }
                (Some("--approve-deepseek-judgement"), [_, availability, ..])
                    if !judgement
                        && matches!(
                            availability.to_str(),
                            Some("observed" | "temporarily_unavailable" | "unavailable")
                        ) =>
                {
                    judgement = true;
                    2
                }
                (Some("--workspace"), [_, label, directory, ..])
                    if !workspace
                        && label.to_str().is_some_and(valid_workspace_label)
                        && directory
                            .to_str()
                            .is_some_and(|dir| Path::new(dir).is_absolute()) =>
                {
                    workspace = true;
                    3
                }
                (Some("--sense-foreground" | "--no-sense-foreground"), _) if !foreground_set => {
                    foreground_set = true;
                    1
                }
                (Some("--sense-wifi" | "--no-sense-wifi"), _) if !sense_wifi => {
                    sense_wifi = true;
                    1
                }
                (Some("--sense-power" | "--no-sense-power"), _) if !sense_power => {
                    sense_power = true;
                    1
                }
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
            };
            let (option, rest) = args.split_at(count);
            startup
                .resident
                .extend(option.iter().map(OsString::as_os_str));
            args = rest;
        }
        Ok(startup)
    }

    pub(crate) fn validate_launcher(
        &self,
        sibling: &Path,
        canonicalize: impl Fn(&Path) -> io::Result<PathBuf>,
    ) -> io::Result<()> {
        let canonicalize = |path: &Path| {
            canonicalize(path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Cannot validate sibling launcher ({}).\n{USAGE}",
                        error.kind()
                    ),
                )
            })
        };
        if let Some(requested) = self.launcher
            && (!requested.is_absolute() || canonicalize(requested)? != canonicalize(sibling)?)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Startup must target the sibling CyberSpine launcher.\n{USAGE}"),
            ));
        }
        Ok(())
    }
}

// Match the resident's registered workspace display-name rules.
fn valid_workspace_label(label: &str) -> bool {
    !matches!(label.trim(), "" | "." | "..")
        && !label.chars().any(|c| {
            c.is_control()
                || matches!(c, '/' | '\\' | ':' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

pub(crate) fn sibling_launcher(tray: &Path) -> PathBuf {
    tray.with_file_name("CyberSpineResident.exe")
}

pub(crate) fn resident_command(image: &Path, args: &[&OsStr]) -> Command {
    let mut command = Command::new(image);
    command.arg("--tray-resident").args(args);
    command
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
        assert_eq!(launcher, tray.with_file_name("CyberSpineResident.exe"));
        let validate = |args: &[OsString]| {
            StartupArgs::parse(args)?.validate_launcher(&launcher, |p| Ok(p.to_owned()))
        };
        assert!(validate(&[]).is_ok());
        assert!(validate(&args).is_ok());
        for invalid in [
            ["--launch-resident".into(), "CyberSpineResident.exe".into()],
            [
                "--launch-resident".into(),
                tray.with_file_name("CyberSpine.exe").into_os_string(),
            ],
        ] {
            assert!(validate(&invalid).is_err());
        }
    }

    #[test]
    fn only_accepts_one_of_each_supported_option_with_valid_values() {
        let absolute = if cfg!(windows) {
            r"C:\Test Workspace"
        } else {
            "/Test Workspace"
        };
        let judgement = "--approve-deepseek-judgement";
        let workspace = "--workspace";
        let parse = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(OsString::from).collect();
            StartupArgs::parse(&args).map(|_| ())
        };
        for availability in ["observed", "temporarily_unavailable", "unavailable"] {
            assert!(parse(&[judgement, availability]).is_ok());
            assert!(parse(&[workspace, "工作区", absolute, judgement, availability]).is_ok());
        }
        assert!(parse(&[workspace, "工作区", absolute]).is_ok());
        for sensor in [
            "--sense-foreground",
            "--no-sense-foreground",
            "--sense-wifi",
            "--no-sense-wifi",
            "--sense-power",
            "--no-sense-power",
        ] {
            assert!(parse(&[sensor]).is_ok());
            for invalid in [[sensor, sensor], [sensor, "true"]] {
                assert_eq!(parse(&invalid).unwrap_err().to_string(), USAGE);
            }
        }
        for invalid in [
            &[judgement, "observed", judgement, "unavailable"][..],
            &[workspace, "One", absolute, workspace, "Two", absolute],
            &["--launch-resident", absolute, "--launch-resident", absolute],
            &["--no-sense-idle"],
            &["--sense-foreground", "--no-sense-foreground"],
            &["--sense-wifi", "--no-sense-wifi"],
            &["--sense-power", "--no-sense-power"],
            &[judgement, "available"],
            &[judgement],
            &[workspace, "Relative", "relative"],
            &[workspace, "", absolute],
            &[workspace, "Missing directory"],
            &["--launch-resident", ""],
        ] {
            let error = parse(invalid).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), USAGE);
        }
    }

    #[test]
    fn managed_command_forwards_only_resident_options() {
        let directory = std::env::temp_dir().join("Workspace With Spaces 工作区");
        let image = directory.join("CyberSpineResident.exe");
        let resident_args = [
            "--no-sense-foreground".into(),
            "--sense-wifi".into(),
            "--sense-power".into(),
            "--approve-deepseek-judgement".into(),
            "observed".into(),
            "--workspace".into(),
            "Test Workspace 工作区".into(),
            directory.into_os_string(),
        ];
        let mut args = resident_args.to_vec();
        args.splice(3..3, ["--launch-resident".into(), image.clone().into()]);
        let startup = StartupArgs::parse(&args).unwrap();
        let command = resident_command(&image, &startup.resident);
        assert_eq!(command.get_program(), image.as_os_str());
        assert!(
            command
                .get_args()
                .eq(std::iter::once(OsStr::new("--tray-resident"))
                    .chain(resident_args.iter().map(OsString::as_os_str)))
        );

        let startup = StartupArgs::parse(&[]).unwrap();
        let command = resident_command(&image, &startup.resident);
        assert!(command.get_args().eq([OsStr::new("--tray-resident")]));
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
