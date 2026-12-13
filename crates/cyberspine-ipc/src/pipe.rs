use super::*;
use sha2::{Digest, Sha256};
use std::fmt::{self, Write as _};

/// Failure to bind the Windows IPC server.
#[derive(Debug)]
pub enum BindPipeError {
    /// The endpoint could not be claimed as the first instance. Do not retry.
    AlreadyRunning(io::Error),
    /// Another startup failure, with its original I/O error.
    Io(io::Error),
}

impl fmt::Display for BindPipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning(_) => f.write_str("CyberSpine is already running"),
            Self::Io(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for BindPipeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AlreadyRunning(error) | Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for BindPipeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(super) fn classify_first_instance_error(error: io::Error) -> BindPipeError {
    // WinError.h defines ERROR_ACCESS_DENIED (5) and ERROR_PIPE_BUSY (231).
    // https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--0-499-
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;

    // CreateNamedPipeW documents access denied for a duplicate first instance.
    // https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew
    // Windows can also report busy when the sole server instance already
    // exists. Access denied can also reflect the endpoint ACL, so fail closed
    // in either case on this exclusive create path.
    match error.raw_os_error() {
        Some(ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY) => BindPipeError::AlreadyRunning(error),
        _ => BindPipeError::Io(error),
    }
}

/// The trusted launcher supplies independent, persistent random tokens.
/// Names are discoverable, so never use the digest as a bearer token.
pub(super) fn name(role: Role, token: &Token) -> String {
    let digest = Sha256::new()
        .chain_update(b"CyberSpine/pipe/v1/")
        .chain_update(role.actor())
        .chain_update([0])
        .chain_update(token)
        .finalize();
    let mut path = format!(r"\\.\pipe\CyberSpine-{}-", role.actor());
    for byte in digest {
        write!(path, "{byte:02x}").expect("writing to String cannot fail");
    }
    path
}

pub(super) fn user_acl(sid: &str) -> io::Result<String> {
    // Keep SDDL syntax out of the SID. Win32 validates the SID itself.
    let numeric = sid
        .strip_prefix("S-1-")
        .ok_or(io::ErrorKind::InvalidInput)?;
    if numeric
        .split('-')
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!("D:P(A;;GA;;;{sid})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_instance_create_errors_distinguish_ownership() {
        for code in [5, 231] {
            let error = classify_first_instance_error(io::Error::from_raw_os_error(code));
            assert_eq!(error.to_string(), "CyberSpine is already running");
            assert!(matches!(
                error,
                BindPipeError::AlreadyRunning(source) if source.raw_os_error() == Some(code)
            ));
        }

        let error = classify_first_instance_error(io::Error::from_raw_os_error(87));
        assert!(matches!(
            error,
            BindPipeError::Io(source) if source.raw_os_error() == Some(87)
        ));
    }

    #[test]
    fn pipe_names_bind_role_and_all_token_bytes() {
        let mut token = [1; 32];
        let mcp = name(Role::Mcp, &token);
        assert_eq!(
            mcp,
            r"\\.\pipe\CyberSpine-mcp-6f42f16e1c366911ae9bcfad68cb34fed6d65743fc8e91d469b951243251c20a"
        );
        assert_ne!(mcp, name(Role::Ui, &token));
        for i in 0..32 {
            token[i] ^= 1;
            assert_ne!(mcp, name(Role::Mcp, &token));
            token[i] ^= 1;
        }
    }

    #[test]
    fn acl_cannot_append_another_grant() {
        assert_eq!(user_acl("S-1-5-21-42").unwrap(), "D:P(A;;GA;;;S-1-5-21-42)");
        for sid in ["", "S-1-", "S-1-5--1", "S-1-5-1\0", "S-1-5-1)(A;;GA;;;WD"] {
            assert!(user_acl(sid).is_err());
        }
    }
}
