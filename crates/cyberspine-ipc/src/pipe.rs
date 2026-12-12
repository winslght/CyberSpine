use super::*;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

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
