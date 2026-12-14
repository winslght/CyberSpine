use std::process::ExitCode;

#[cfg(any(windows, test))]
use std::io::{self, Read, Write};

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
    let mut tokens = [[0; 32]; 2];
    getrandom::fill(tokens.as_flattened_mut()).map_err(|_| "Cannot generate IPC provisioning")?;

    let mut command = Command::new(exe);
    command
        .args(resident_args(&sid, args))
        .stdin(Stdio::piped());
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
fn resident_args<'a>(sid: &'a str, args: &'a [String]) -> impl Iterator<Item = &'a str> {
    ["--agent", "--serve", "--ipc-user-sid", sid]
        .into_iter()
        .chain(args.iter().map(String::as_str))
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

    #[test]
    fn forwards_resident_options_as_separate_arguments_in_order() {
        let options = [
            "--sense-foreground",
            "--approvals",
            r"C:\My Data\approvals.db",
            "--sense-idle",
            "--sense-wifi",
            "--sense-power",
            "--approve-deepseek-brief",
            "observed",
            "--workspace",
            "Work space",
            r"C:\My Work",
        ];
        let args = options.map(str::to_owned);
        let sid = "S-1-5-21-42";
        let actual: Vec<_> = resident_args(sid, &args).collect();
        assert_eq!(&actual[..4], &["--agent", "--serve", "--ipc-user-sid", sid]);
        assert_eq!(&actual[4..], &options);
    }

    #[test]
    fn provisioning_is_exactly_two_raw_tokens_in_role_order() {
        let tokens = [[0xA5; 32], [0x5A; 32]];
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
