#[cfg(windows)]
mod desktop;

#[cfg(windows)]
fn main() {
    desktop::run();
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("CyberSpine GPUI preview unavailable on this platform. Windows required.");
    std::process::ExitCode::from(2)
}
