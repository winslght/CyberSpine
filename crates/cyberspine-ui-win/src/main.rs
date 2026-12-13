use std::process::ExitCode;

#[cfg(windows)]
mod desktop;

#[cfg(windows)]
fn main() -> ExitCode {
    let smoke_exit = std::env::args_os().skip(1).any(|arg| arg == "--smoke-exit");
    desktop::run(smoke_exit)
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("cyberspine-ui-win requires Windows");
    ExitCode::from(2)
}
