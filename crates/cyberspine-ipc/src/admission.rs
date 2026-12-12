use super::{Role, Serialize};

/// Only fixed-width identifiers can enter the transport ledger. None is
/// serialized as JSON null (unknown), including for partial lookup failures.
#[derive(Default, Serialize)]
pub(crate) struct Facts {
    pub pid: Option<u32>,
    pub session_id: Option<u32>,
    pub pipe_session_id: Option<u32>,
    pub integrity_level: Option<u32>,
    pub image_path_hash: Option<[u8; 32]>,
}

#[derive(Default)]
pub(crate) enum Boundary {
    #[default]
    Unknown,
    #[cfg(any(unix, test))]
    UnixSocket,
    #[cfg(any(windows, test))]
    NamedPipe { server_session: u32 },
}

/// Listener evidence for one accepted stream. No wire representation.
#[derive(Default)]
pub struct PeerIdentity {
    pub(crate) facts: Facts,
    pub(crate) boundary: Boundary,
}

impl PeerIdentity {
    pub(crate) fn admits(&self, endpoint: Role, verified_token_role: Option<Role>) -> bool {
        if verified_token_role != Some(endpoint) {
            return false;
        }
        match self.boundary {
            Boundary::Unknown => false,
            #[cfg(any(unix, test))]
            Boundary::UnixSocket => true,
            #[cfg(any(windows, test))]
            Boundary::NamedPipe { server_session } => {
                server_session != u32::MAX
                    && self.facts.pid.is_some_and(|pid| pid != 0)
                    && self.facts.session_id == Some(server_session)
                    && self.facts.pipe_session_id == Some(server_session)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe() -> PeerIdentity {
        PeerIdentity {
            boundary: Boundary::NamedPipe { server_session: 7 },
            facts: Facts {
                pid: Some(42),
                session_id: Some(7),
                pipe_session_id: Some(7),
                ..Facts::default()
            },
        }
    }

    #[test]
    fn both_roles_require_matching_process_pipe_and_server_sessions() {
        for role in [Role::Ui, Role::Mcp] {
            let mut peer = pipe();
            assert!(peer.admits(role, Some(role)));
            for (process, pipe) in [
                (Some(8), Some(8)),
                (Some(7), Some(8)),
                (Some(8), Some(7)),
                (None, Some(7)),
                (Some(7), None),
            ] {
                peer.facts.session_id = process;
                peer.facts.pipe_session_id = pipe;
                assert!(!peer.admits(role, Some(role)));
            }
        }
    }

    #[test]
    fn unknown_identity_or_missing_pid_cannot_authenticate_ui() {
        assert!(!PeerIdentity::default().admits(Role::Ui, Some(Role::Ui)));
        let mut peer = pipe();
        for pid in [None, Some(0)] {
            peer.facts.pid = pid;
            assert!(!peer.admits(Role::Ui, Some(Role::Ui)));
        }
    }

    #[test]
    fn identity_never_substitutes_for_the_endpoint_token() {
        for peer in [
            pipe(),
            PeerIdentity::default(),
            PeerIdentity {
                boundary: Boundary::UnixSocket,
                ..PeerIdentity::default()
            },
        ] {
            for role in [Role::Ui, Role::Mcp] {
                assert!(!peer.admits(role, None));
            }
            assert!(!peer.admits(Role::Ui, Some(Role::Mcp)));
            assert!(!peer.admits(Role::Mcp, Some(Role::Ui)));
        }
    }
}
