#[cfg(windows)]
mod desktop;

#[cfg(windows)]
fn main() {
    desktop::run(None);
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("CyberSpine status window unavailable on this platform. Windows required.");
    std::process::ExitCode::from(2)
}
