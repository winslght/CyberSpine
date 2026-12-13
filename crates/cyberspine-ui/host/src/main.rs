#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod resident;

#[cfg(windows)]
fn main() {
    desktop::run();
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("CyberSpine status window unavailable on this platform. Windows required.");
    std::process::ExitCode::from(2)
}
