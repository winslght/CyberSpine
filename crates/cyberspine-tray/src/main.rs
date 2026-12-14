#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(windows)]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match cyberspine_tray::windows::run_with_args(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            cyberspine_tray::windows::report_failure(error.as_ref());
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("CyberSpine tray is supported only on Windows.");
    ExitCode::from(2)
}
