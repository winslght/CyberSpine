#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod resident_launch;

use std::process::ExitCode;

#[cfg(windows)]
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("CyberSpine tray stopped: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(launcher) = resident_launch::requested_launcher(&args)? {
        resident_launch::start(launcher)?;
    }
    if let Some(_instance) = resident_launch::claim_tray()? {
        cyberspine_tray::windows::run_host()?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("CyberSpine tray is supported only on Windows.");
    ExitCode::from(2)
}
