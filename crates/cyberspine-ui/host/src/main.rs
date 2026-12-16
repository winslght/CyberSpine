#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod resident;

#[cfg(any(windows, test))]
fn sibling_resident(host_image: &std::path::Path) -> std::path::PathBuf {
    host_image.with_file_name("CyberSpineResident.exe")
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    desktop::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("CyberSpine status window unavailable on this platform. Windows required.");
    std::process::ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #[test]
    fn resident_path_is_a_sibling_in_an_install_directory_with_spaces() {
        let install = std::env::temp_dir().join("CyberSpine fixed version");
        let image = install.join("cyberspine-ui-preview.exe");
        assert_eq!(
            super::sibling_resident(&image),
            install.join("CyberSpineResident.exe")
        );
    }
}
