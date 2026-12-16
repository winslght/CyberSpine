use std::process::ExitCode;

#[cfg(any(windows, test))]
use crate::desktop_resident::{Options, WINDOWS_ENDPOINT_FLAG};
#[cfg(any(windows, test))]
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(any(windows, test))]
const APPROVALS_DB: &str = "approvals.db";
#[cfg(any(windows, test))]
use cyberspine_agent::resident::workspace_registrations::Registrations;
#[cfg(any(windows, test))]
pub(crate) const DAILY_COUNTS: &str = "daily-counts";

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> ExitCode {
    eprintln!("The desktop resident launcher is supported only on Windows");
    ExitCode::FAILURE
}

#[cfg(windows)]
pub const ALREADY_RUNNING: u8 = 3;

#[cfg(windows)]
pub fn run(args: &[String]) -> ExitCode {
    use cyberspine_ipc::ConsoleShutdown;
    use windows_sys::Win32::System::Console::GetConsoleCP;

    // SAFETY: this call takes no arguments; zero means there is no console code page.
    let has_console = unsafe { GetConsoleCP() } != 0;
    // Keep the launcher waiting on Ctrl+C while the child handles the same event.
    let _shutdown = if has_console {
        match ConsoleShutdown::install() {
            Ok(shutdown) => Some(shutdown),
            Err(_) => {
                eprintln!("Cannot install desktop launcher shutdown handler");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let (mut child, sent) = match spawn(args, has_console) {
        Ok(result) => result,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let Ok(status) = child.wait() else {
        eprintln!("Cannot wait for desktop resident");
        return ExitCode::FAILURE;
    };
    if status.success() {
        if sent {
            return ExitCode::SUCCESS;
        }
        eprintln!("Cannot send IPC provisioning to desktop resident");
        return ExitCode::FAILURE;
    }
    // The child reports details on inherited stderr. Keep its full Windows exit code.
    if status.code() != Some(i32::from(ALREADY_RUNNING)) {
        eprintln!("Desktop resident exited with {status}");
    }
    std::process::exit(status.code().unwrap_or(1));
}

#[cfg(windows)]
fn spawn(args: &[String], has_console: bool) -> Result<(std::process::Child, bool), &'static str> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };

    let exe = std::env::current_exe().map_err(|_| "Cannot locate desktop resident executable")?;
    let sid = cyberspine_ipc::windows::current_user_sid().map_err(|_| "Cannot read user SID")?;
    let argv = resident_args(&sid, args, prepare_default_dirs)?;
    let mut tokens = [[0; 32]; 2];
    getrandom::fill(tokens.as_flattened_mut()).map_err(|_| "Cannot generate IPC provisioning")?;

    let mut command = Command::new(exe);
    command.args(argv).stdin(Stdio::piped());
    if !has_console {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|_| "Cannot start desktop resident")?;
    let input = child.stdin.take().expect("child stdin is piped");
    // Passing stdin by value closes the pipe on success and on a write error.
    let sent = write_provisioning(input, &tokens).is_ok();
    Ok((child, sent))
}

#[cfg(any(windows, test))]
fn resident_args(
    sid: &str,
    args: &[String],
    default_root: impl FnOnce(bool) -> Result<PathBuf, &'static str>,
) -> Result<Vec<String>, &'static str> {
    let mut argv = Vec::from(["--agent", "--serve", WINDOWS_ENDPOINT_FLAG, sid].map(str::to_owned));
    argv.extend_from_slice(args);
    // Use the resident parser so an option spelling inside a value stays a value.
    // Let the resident report its usual usage and exit code for malformed input.
    let Some(explicit) = Options::parse_arguments(&argv[2..], WINDOWS_ENDPOINT_FLAG) else {
        return Ok(argv);
    };
    let mut approvals = explicit.approvals.clone();
    let needs_counts = explicit.daily_counts_dir.is_none();
    if explicit.approvals.is_none() || needs_counts {
        let root = default_root(needs_counts)?;
        approvals.get_or_insert_with(|| root.join(APPROVALS_DB));
        for (needed, flag, name) in [
            (explicit.approvals.is_none(), "--approvals", APPROVALS_DB),
            (needs_counts, "--daily-counts-dir", DAILY_COUNTS),
        ] {
            if needed {
                let path = root.join(name);
                let path = path
                    .to_str()
                    .ok_or("Cannot encode desktop resident data path")?;
                argv.extend([flag.to_owned(), path.to_owned()]);
            }
        }
    }
    if explicit.foreground.is_none() {
        argv.push("--sense-foreground".into());
    }
    if explicit.idle.is_none() {
        argv.push("--sense-idle".into());
    }
    if explicit.sense_wifi.is_none() {
        argv.push("--sense-wifi".into());
    }
    if explicit.sense_power.is_none() {
        argv.push("--sense-power".into());
    }
    if !explicit.has_cli_workspace()
        && let Some(root) = approvals.as_deref().and_then(Path::parent)
    {
        let root = if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        };
        match Registrations::load(root) {
            Ok(Some(saved)) => {
                let original_len = argv.len();
                for entry in saved.entries {
                    argv.extend([
                        "--resume-workspace-for".into(),
                        entry.app.clone(),
                        entry.app,
                        entry.path,
                    ]);
                }
                if argv.len() != original_len
                    && Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).is_none()
                {
                    argv.truncate(original_len);
                    eprintln!("已保存的工作区登记与本次启动选项冲突，这次启动未使用登记。");
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("{}", error.message()),
        }
    }
    Ok(argv)
}

#[cfg(windows)]
pub(crate) fn prepare_default_dirs(needs_counts: bool) -> Result<PathBuf, &'static str> {
    let root = app_data_root()?;
    if needs_counts {
        create_local_dir(&root.join(DAILY_COUNTS))
            .map_err(|_| "Cannot prepare desktop resident daily counts directory")?;
    }
    Ok(root)
}

#[cfg(windows)]
fn app_data_root() -> Result<PathBuf, &'static str> {
    let root = app_data_path().map_err(|_| "Cannot locate local app data for desktop resident")?;
    create_local_dir(&root).map_err(|_| "Cannot prepare desktop resident data directory")?;
    Ok(root)
}

#[cfg(windows)]
fn app_data_path() -> io::Result<PathBuf> {
    cyberspine_ipc::windows::desktop_data_path()
}

#[cfg(windows)]
pub(crate) fn existing_activity_dir() -> io::Result<PathBuf> {
    let root = app_data_path()?;
    check_local_dir(&root)?;
    let counts = root.join(DAILY_COUNTS);
    check_local_dir(&counts)?;
    Ok(counts)
}

#[cfg(windows)]
fn create_local_dir(path: &std::path::Path) -> io::Result<()> {
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    check_local_dir(path)
}

#[cfg(windows)]
fn check_local_dir(path: &std::path::Path) -> io::Result<()> {
    use std::{fs, os::windows::fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

#[cfg(windows)]
pub fn open_desktop() -> ExitCode {
    use std::{fs::OpenOptions, process::Command};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows_sys::w;

    let result = (|| {
        let image = std::env::current_exe().map_err(|_| "Cannot locate CyberSpineResident.exe")?;
        let tray = image.with_file_name("cyberspine-tray.exe");
        if !tray.is_file() {
            return Err("Missing sibling cyberspine-tray.exe");
        }
        Command::new(&tray)
            .current_dir(
                tray.parent()
                    .ok_or("Cannot locate CyberSpine install directory")?,
            )
            .spawn()
            .map_err(|_| "Cannot start cyberspine-tray.exe")?;
        Ok(())
    })();
    let Err(reason) = result else {
        return ExitCode::SUCCESS;
    };
    let logged = (|| -> io::Result<()> {
        let root = app_data_root().map_err(io::Error::other)?.join("logs");
        create_local_dir(&root)?;
        let mut log = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root.join("launcher.log"))?;
        reject_log_reparse_point(&log)?;
        writeln!(log, "Startup failed: {reason}")
    })()
    .is_ok();
    let message: Vec<u16> = format!(
        "CyberSpine 启动失败。{reason}\n{}",
        if logged {
            r"日志 %LOCALAPPDATA%\CyberSpine\logs\launcher.log"
        } else {
            "无法写入启动日志"
        }
    )
    .encode_utf16()
    .chain([0])
    .collect();
    // SAFETY: both strings are NUL-terminated and live for the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            w!("CyberSpine"),
            MB_OK | MB_ICONERROR,
        )
    };
    ExitCode::FAILURE
}

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

#[cfg(windows)]
fn reject_log_reparse_point(log: &std::fs::File) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    if log.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

#[cfg(windows)]
pub fn run_managed(args: &[String]) -> ExitCode {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    fn prepare(args: &[String]) -> Result<(Options, [[u8; 32]; 2]), &'static str> {
        let sid =
            cyberspine_ipc::windows::current_user_sid().map_err(|_| "Cannot read user SID")?;
        let argv = resident_args(&sid, args, prepare_default_dirs)?;
        let options = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG)
            .ok_or("Cannot construct managed desktop resident arguments")?;
        let mut tokens = [[0; 32]; 2];
        getrandom::fill(tokens.as_flattened_mut())
            .map_err(|_| "Cannot generate IPC provisioning")?;
        Ok((options, tokens))
    }

    // The tray releases this gate after assigning us to its process job. Its
    // private pipe stays open until Quit. No endpoint or credential crosses it.
    let mut start = [0];
    if io::stdin().read_exact(&mut start).is_err() || start != [1] {
        eprintln!("Desktop resident did not receive the tray startup signal");
        return ExitCode::from(10);
    }
    let (options, tokens) = match prepare(args) {
        Ok(prepared) => prepared,
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::from(11);
        }
    };
    let stopping = Arc::new(AtomicBool::new(false));
    let watcher = std::thread::Builder::new()
        .name("tray-lifetime".into())
        .spawn({
            let stopping = Arc::clone(&stopping);
            move || {
                let _ = io::stdin().read(&mut [0]);
                stopping.store(true, Ordering::Release);
            }
        });
    if watcher.is_err() {
        eprintln!("Cannot watch the tray shutdown pipe");
        return ExitCode::from(10);
    }
    crate::desktop_resident::serve_managed(options, tokens, || stopping.load(Ordering::Acquire))
}

#[cfg(any(windows, test))]
fn write_provisioning(mut output: impl Write, tokens: &[[u8; 32]; 2]) -> io::Result<()> {
    output.write_all(tokens.as_flattened())
}

#[cfg(any(windows, test))]
pub fn read_provisioning(mut input: impl Read) -> io::Result<[[u8; 32]; 2]> {
    let mut tokens = [[0; 32]; 2];
    input.read_exact(tokens.as_flattened_mut())?;
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-42";
    const PREFIX: [&str; 4] = ["--agent", "--serve", WINDOWS_ENDPOINT_FLAG, SID];

    #[test]
    fn saved_registrations_load_from_ledger_directory_through_resident_parser() {
        use cyberspine_agent::resident::workspace_registrations::{FILE_NAME, Registration};
        use std::fs;

        let root = std::env::temp_dir().join(format!(
            "cyberspine-launcher-workspaces-{}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(root);
        let root = &scratch.0;
        let ledger = root.join("custom.db");
        let path = root.to_str().unwrap();
        let base = [
            "--approvals",
            ledger.to_str().unwrap(),
            "--daily-counts-dir",
            path,
        ]
        .map(str::to_owned);
        Registrations::save(
            root,
            Registration {
                app: "Editor.exe".into(),
                path: path.into(),
            },
        )
        .unwrap();

        let launch = |extra: &[&str]| {
            let mut args = base.to_vec();
            args.extend(extra.iter().map(|arg| (*arg).to_owned()));
            resident_args(SID, &args, |_| panic!("must use paths from CLI")).unwrap()
        };
        for options in [
            &[][..],
            &[
                "--suggest-workspace-on-unlock",
                "--suggest-workspace-on-return",
                "editor.exe",
            ][..],
        ] {
            let argv = launch(options);
            assert!(
                Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG)
                    .unwrap()
                    .has_cli_workspace()
            );
            assert_eq!(
                &argv[argv.len() - 4..],
                &["--resume-workspace-for", "Editor.exe", "Editor.exe", path]
            );
        }

        let explicit = launch(&["--resume-workspace-for", "Other.exe", "Other", path]);
        assert!(Options::parse(&explicit[2..], WINDOWS_ENDPOINT_FLAG).is_some());
        assert!(!explicit.iter().any(|arg| arg == "Editor.exe"));

        let disabled = launch(&["--no-sense-idle"]);
        assert!(
            !Options::parse(&disabled[2..], WINDOWS_ENDPOINT_FLAG)
                .unwrap()
                .has_cli_workspace()
        );

        fs::write(root.join(FILE_NAME), b"{").unwrap();
        let corrupt = launch(&[]);
        assert!(
            !Options::parse(&corrupt[2..], WINDOWS_ENDPOINT_FLAG)
                .unwrap()
                .has_cli_workspace()
        );
        assert_eq!(fs::read(root.join(FILE_NAME)).unwrap(), b"{");

        fs::remove_file(root.join(FILE_NAME)).unwrap();
        assert_eq!(launch(&[]), corrupt);
    }

    #[test]
    fn workspace_return_is_opt_in_and_survives_launcher_defaults() {
        let root = std::env::temp_dir();
        let args = [
            "--workspace",
            "Editor",
            root.to_str().unwrap(),
            "--suggest-workspace-on-return",
            "editor.exe",
        ]
        .map(str::to_owned);
        let forwarded = resident_args(SID, &args, |_| Ok(root.clone())).unwrap();
        let options = Options::parse(&forwarded[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(options.foreground, Some(true));
        assert_eq!(options.idle, Some(true));
        let mut disabled = forwarded.clone();
        disabled.push("--no-sense-idle".into());
        assert!(Options::parse(&disabled[2..], WINDOWS_ENDPOINT_FLAG).is_none());
        assert!(Options::parse(&forwarded[2..], "--ipc").is_none());
        let no_workspace = [&forwarded[2..4], &args[3..]].concat();
        assert!(Options::parse(&no_workspace, WINDOWS_ENDPOINT_FLAG).is_none());

        let both = [
            "--resume-workspace-for",
            "Editor.exe",
            "Editor",
            root.to_str().unwrap(),
            "--suggest-workspace-on-unlock",
            "--suggest-workspace-on-return",
            "editor.exe",
        ]
        .map(str::to_owned);
        let forwarded = resident_args(SID, &both, |_| Ok(root.clone())).unwrap();
        assert!(Options::parse(&forwarded[2..], WINDOWS_ENDPOINT_FLAG).is_some());
        let mut unregistered = both;
        unregistered[6] = "other.exe".into();
        let forwarded = resident_args(SID, &unregistered, |_| Ok(root.clone())).unwrap();
        assert!(Options::parse(&forwarded[2..], WINDOWS_ENDPOINT_FLAG).is_none());
    }

    #[test]
    fn adds_default_local_paths_and_coarse_sensors_with_no_options() {
        let root = PathBuf::from(r"C:\Example User\AppData\Local\CyberSpine");
        let argv = resident_args(SID, &[], |needs_counts| {
            assert!(needs_counts);
            Ok(root.clone())
        })
        .unwrap();
        assert_eq!(&argv[..4], &PREFIX);
        assert_eq!(
            &argv[4..],
            &[
                "--approvals",
                root.join("approvals.db").to_str().unwrap(),
                "--daily-counts-dir",
                root.join("daily-counts").to_str().unwrap(),
                "--sense-foreground",
                "--sense-idle",
                "--sense-wifi",
                "--sense-power",
            ]
        );
        let parsed = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(parsed.approvals, Some(root.join("approvals.db")));
        assert_eq!(parsed.daily_counts_dir, Some(root.join("daily-counts")));
        assert_eq!((parsed.foreground, parsed.idle), (Some(true), Some(true)));
        assert!(!parsed.sense_screen);
        assert_eq!(
            (parsed.sense_wifi, parsed.sense_power),
            (Some(true), Some(true))
        );

        let disabled = ["--no-sense-wifi".into(), "--no-sense-power".into()];
        let argv = resident_args(SID, &disabled, |_| Ok(root)).unwrap();
        let parsed = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(
            (parsed.sense_wifi, parsed.sense_power),
            (Some(false), Some(false))
        );
    }

    #[test]
    fn forwarded_sensing_judgement_and_workspace_keep_managed_defaults() {
        let args = [
            "--sense-wifi",
            "--sense-power",
            "--approve-deepseek-judgement-for",
            "Editor.exe",
            "observed",
            "--workspace",
            "Test Workspace",
            r"C:\Test Workspace",
        ]
        .map(str::to_owned);
        let root = PathBuf::from(r"C:\Local State");
        let argv = resident_args(SID, &args, |needs_counts| {
            assert!(needs_counts);
            Ok(root.clone())
        })
        .unwrap();
        assert_eq!(&argv[..4], &PREFIX);
        assert_eq!(&argv[4..4 + args.len()], &args);
        let parsed = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(parsed.approvals, Some(root.join("approvals.db")));
        assert_eq!(parsed.daily_counts_dir, Some(root.join("daily-counts")));
        assert_eq!((parsed.foreground, parsed.idle), (Some(true), Some(true)));

        let without_workspace = &argv[2..9];
        assert!(Options::parse(without_workspace, WINDOWS_ENDPOINT_FLAG).is_none());
        let mut invalid_app = argv;
        invalid_app[7] = r"C:\Editor.exe".into();
        assert!(Options::parse(&invalid_app[2..], WINDOWS_ENDPOINT_FLAG).is_none());
    }

    #[test]
    fn explicit_paths_and_sensor_choices_win_and_keep_argument_order() {
        let options = [
            "--sense-foreground",
            "--approvals",
            r"C:\My Data\approvals.db",
            "--no-sense-idle",
            "--daily-counts-dir",
            r"C:\My Data\Daily Counts",
            "--sense-wifi",
            "--sense-power",
            "--sense-screen",
            "--approve-deepseek-brief",
            "observed",
            "--workspace",
            "Work space",
            r"C:\My Work",
        ];
        let args = options.map(str::to_owned);
        let actual = resident_args(SID, &args, |_| panic!("both paths are explicit")).unwrap();
        assert_eq!(&actual[..4], &PREFIX);
        assert_eq!(&actual[4..], &options);
        let parsed = Options::parse(&actual[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!((parsed.foreground, parsed.idle), (Some(true), Some(false)));
        assert!(parsed.sense_screen);
        let mut disabled = actual;
        disabled.push("--no-sense-screen".into());
        assert!(
            !Options::parse(&disabled[2..], WINDOWS_ENDPOINT_FLAG)
                .unwrap()
                .sense_screen
        );
    }

    #[test]
    fn an_option_spelling_in_a_workspace_label_does_not_suppress_a_default() {
        let args = [
            "--workspace",
            "--approvals",
            r"C:\My Work",
            "--daily-counts-dir",
            r"C:\My Data\Daily Counts",
            "--no-sense-foreground",
        ]
        .map(str::to_owned);
        let root = PathBuf::from(r"C:\Local State");
        let argv = resident_args(SID, &args, |needs_counts| {
            assert!(!needs_counts);
            Ok(root.clone())
        })
        .unwrap();
        let parsed = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(parsed.approvals, Some(root.join("approvals.db")));
        assert_eq!(
            parsed.daily_counts_dir,
            Some(PathBuf::from(r"C:\My Data\Daily Counts"))
        );
        assert_eq!((parsed.foreground, parsed.idle), (Some(false), Some(true)));
    }

    #[test]
    fn an_explicit_ledger_still_gets_default_daily_counts() {
        let ledger = r"C:\My Data\approvals.db";
        let args = ["--approvals", ledger].map(str::to_owned);
        let root = PathBuf::from(r"C:\Local State");
        let argv = resident_args(SID, &args, |needs_counts| {
            assert!(needs_counts);
            Ok(root.clone())
        })
        .unwrap();
        let parsed = Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).unwrap();
        assert_eq!(parsed.approvals, Some(PathBuf::from(ledger)));
        assert_eq!(parsed.daily_counts_dir, Some(root.join("daily-counts")));
    }

    #[test]
    fn missing_explicit_value_is_not_filled_by_a_default() {
        let args = ["--approvals".to_owned()];
        let argv = resident_args(SID, &args, |_| panic!("invalid options")).unwrap();
        assert_eq!(&argv[4..], &args);
        assert!(Options::parse(&argv[2..], WINDOWS_ENDPOINT_FLAG).is_none());
    }

    #[test]
    fn provisioning_is_two_raw_tokens_in_role_order_and_absent_from_argv() {
        let tokens = [[b'M'; 32], [b'U'; 32]];
        let argv = resident_args(SID, &[], |_| Ok(PathBuf::from(r"C:\Local State"))).unwrap();
        for token in &tokens {
            let token = std::str::from_utf8(token).unwrap();
            assert!(argv.iter().all(|arg| !arg.contains(token)));
        }
        let mut bytes = Vec::new();
        write_provisioning(&mut bytes, &tokens).unwrap();
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[..32], &tokens[0]);
        assert_eq!(&bytes[32..], &tokens[1]);
        assert_eq!(read_provisioning(bytes.as_slice()).unwrap(), tokens);
    }

    #[test]
    fn provisioning_rejects_incomplete_frames() {
        let bytes = [0; 64];
        for len in 0..bytes.len() {
            assert_eq!(
                read_provisioning(&bytes[..len]).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
    }
}
