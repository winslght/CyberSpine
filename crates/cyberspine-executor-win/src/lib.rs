//! Windows shell adapter for the trusted resident's workspace executor.
#![deny(unsafe_code)]

use cyberspine_executor::{OpenError, Opener};
use std::path::Path;

#[cfg(windows)]
mod windows;

/// Opens an executor-resolved directory in the Windows shell.
pub struct WindowsOpener;

impl Opener for WindowsOpener {
    #[cfg(windows)]
    fn open(&mut self, directory: &Path) -> Result<(), OpenError> {
        windows::open(&verified_directory(directory)?)
    }

    #[cfg(not(windows))]
    fn open(&mut self, _: &Path) -> Result<(), OpenError> {
        Err(OpenError::IdentityUnverified)
    }
}

#[cfg(any(windows, test))]
fn verified_directory(path: &Path) -> Result<std::path::PathBuf, OpenError> {
    if !path.is_absolute() {
        return Err(OpenError::IdentityUnverified);
    }

    // The executor supplies a canonical path. Refuse a new redirection
    // rather than opening a target the executor never checked.
    path.canonicalize()
        .ok()
        .filter(|resolved| resolved == path && resolved.is_dir())
        .ok_or(OpenError::IdentityUnverified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_verification_refuses_invalid_paths() {
        let file = std::env::current_exe().unwrap().canonicalize().unwrap();
        let directory = file.parent().unwrap();
        let missing = directory.join(format!("task071-missing-{}", std::process::id()));
        assert_eq!(verified_directory(directory).unwrap(), directory);
        for path in [Path::new("relative"), &missing, &file] {
            assert_eq!(verified_directory(path), Err(OpenError::IdentityUnverified));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_refuses_an_existing_directory() {
        let directory = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(
            WindowsOpener.open(&directory),
            Err(OpenError::IdentityUnverified)
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "opens an Explorer window in the interactive Windows session"]
    fn opens_operator_temp_folder() {
        let directory = std::env::var_os("CYBERSPINE_TEST_WORKSPACE").unwrap();
        let directory = Path::new(&directory).canonicalize().unwrap();
        WindowsOpener.open(&directory).unwrap();
    }
}
