use crate::Token;
use std::io::{self, Read};
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

#[cfg(any(unix, windows))]
pub(super) const UI_TOKEN_FILE: &str = "ui.token";

#[cfg(any(windows, test))]
pub(super) fn check_private_object(
    expected_kind: bool,
    reparse: bool,
    owned: bool,
    owner_only: bool,
) -> io::Result<()> {
    if !expected_kind || reparse {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !owned || !owner_only {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub(super) fn read_token(mut input: impl Read) -> io::Result<Token> {
    let mut token = Token::default();
    match input.read_exact(&mut token) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(io::ErrorKind::InvalidData.into());
        }
        result => result?,
    }
    if input.take(1).read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(token)
}

#[cfg(any(windows, test))]
pub(super) fn check_server_image(expected: &Path, image: io::Result<PathBuf>) -> io::Result<()> {
    // Compare the spelling as reported by the OS, without following aliases
    // or applying case folding on a potentially case-sensitive directory.
    if expected.is_absolute() && image.is_ok_and(|path| path.as_os_str() == expected.as_os_str()) {
        return Ok(());
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_rejects_wrong_kind_reparse_owner_and_permissions() {
        assert!(check_private_object(true, false, true, true).is_ok());
        for result in [
            check_private_object(false, false, true, true),
            check_private_object(true, true, true, true),
            check_private_object(true, false, false, true),
            check_private_object(true, false, true, false),
        ] {
            assert!(result.is_err());
        }
    }

    #[test]
    fn reads_only_one_exact_binary_token() {
        let mut bytes = [0; 33];
        getrandom::fill(&mut bytes).unwrap();
        for size in [0, 31, 33] {
            let error = read_token(&bytes[..size]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.get_ref().is_none());
        }
        assert!(read_token(&bytes[..32]).is_ok_and(|token| token == bytes[..32]));
    }

    #[test]
    fn server_verifier_rejects_mismatch_alias_and_lookup_failure() {
        let root = std::env::current_dir().unwrap();
        let expected = root.join("resident.exe");
        assert!(check_server_image(&expected, Ok(expected.clone())).is_ok());
        for image in [
            Ok(root.join("other/resident.exe")),
            Ok(root.join("./resident.exe")),
            Err(io::ErrorKind::NotFound.into()),
        ] {
            let error = check_server_image(&expected, image).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        assert!(
            check_server_image(Path::new("resident.exe"), Ok(PathBuf::from("resident.exe")))
                .is_err()
        );
    }
}
