use std::process::ExitCode;

#[cfg(windows)]
mod windows;

#[derive(Clone, Copy)]
enum Operation {
    Enable,
    Disable,
    Status,
}

pub fn run(args: &[String]) -> ExitCode {
    let operation = match args {
        [arg] if arg == "enable" => Operation::Enable,
        [arg] if arg == "disable" => Operation::Disable,
        [arg] if arg == "status" => Operation::Status,
        _ => {
            eprintln!("Usage: CyberSpineResident --autostart enable|disable|status");
            return ExitCode::from(2);
        }
    };
    run_operation(operation)
}

#[cfg(not(windows))]
fn run_operation(_: Operation) -> ExitCode {
    println!("autostart: unsupported (Windows only)");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn run_operation(operation: Operation) -> ExitCode {
    match windows::apply(operation) {
        Ok(status) => {
            println!("autostart: {}", status.label());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Cannot manage Windows sign-in startup: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(windows, test))]
const RUN_LIMIT: usize = 260;

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum Status {
    Enabled,
    Disabled,
    Mismatch,
}

#[cfg(windows)]
impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Enabled => "enabled (current-user Run entry)",
            Self::Disabled => "disabled",
            Self::Mismatch => "mismatch (startup path or command differs; run enable to repair)",
        }
    }
}

#[cfg(any(windows, test))]
enum Entry {
    Missing,
    Command(String),
    Invalid,
}

#[cfg(any(windows, test))]
fn startup_command(tray: &str, launcher: &str) -> Option<String> {
    if [tray, launcher]
        .iter()
        .any(|path| path.is_empty() || path.contains(['"', '\0']))
    {
        return None;
    }
    let command = format!(r#""{tray}" --launch-resident "{launcher}""#);
    (command.encode_utf16().count() <= RUN_LIMIT).then_some(command)
}

#[cfg(any(windows, test))]
fn registration_status(entry: &Entry, expected: Option<&str>) -> Status {
    match entry {
        Entry::Missing => Status::Disabled,
        // A case-only path change can matter in Windows case-sensitive directories.
        Entry::Command(command) if Some(command.as_str()) == expected => Status::Enabled,
        Entry::Invalid | Entry::Command(_) => Status::Mismatch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAY: &str = r"C:\Program Files\脊柱\cyberspine-tray.exe";
    const LAUNCHER: &str = r"C:\Program Files\脊柱\CyberSpineResident.exe";

    #[test]
    fn quotes_both_paths_and_leaves_defaults_to_launcher() {
        assert_eq!(
            startup_command(TRAY, LAUNCHER).unwrap(),
            r#""C:\Program Files\脊柱\cyberspine-tray.exe" --launch-resident "C:\Program Files\脊柱\CyberSpineResident.exe""#,
        );
        assert!(startup_command(TRAY, "a\"b").is_none());
        assert!(startup_command("a\0b", LAUNCHER).is_none());
    }

    #[test]
    fn run_limit_counts_utf16_units() {
        let overhead = startup_command("x", LAUNCHER)
            .unwrap()
            .encode_utf16()
            .count()
            - 1;
        let tray = format!("{}x", "a".repeat(RUN_LIMIT - overhead - 1));
        assert!(startup_command(&tray, LAUNCHER).is_some());
        let too_long = format!("{}😀", &tray[..tray.len() - 1]);
        assert!(startup_command(&too_long, LAUNCHER).is_none());
    }

    #[test]
    fn reports_missing_matching_moved_and_altered_registrations() {
        let command = startup_command(TRAY, LAUNCHER).unwrap();
        let expected = Some(command.as_str());
        assert_eq!(
            registration_status(&Entry::Missing, expected),
            Status::Disabled
        );
        assert_eq!(
            registration_status(&Entry::Invalid, expected),
            Status::Mismatch
        );
        assert_eq!(
            registration_status(&Entry::Command(command.clone()), expected),
            Status::Enabled,
        );
        for altered in [
            command.replace(TRAY, r"D:\CyberSpine\cyberspine-tray.exe"),
            command.replace(LAUNCHER, r"D:\CyberSpine\CyberSpineResident.exe"),
            format!("{command} --no-sense-idle"),
        ] {
            assert_eq!(
                registration_status(&Entry::Command(altered), expected),
                Status::Mismatch,
            );
        }
        assert_eq!(
            registration_status(&Entry::Command(command), None),
            Status::Mismatch
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_platform_does_not_report_success() {
        assert_eq!(run(&["status".into()]), ExitCode::FAILURE);
        assert_eq!(run(&["enable".into(), "extra".into()]), ExitCode::from(2));
    }
}
