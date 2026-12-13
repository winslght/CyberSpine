#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod resident;

#[cfg(windows)]
fn main() {
    desktop::run(Some(Box::new(resident::read_status)));
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("CyberSpine status window unavailable on this platform. Windows required.");
    std::process::ExitCode::from(2)
}
