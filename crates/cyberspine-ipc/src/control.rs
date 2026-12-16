use super::{Connector, PerceptionFreshness, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub(super) const UI_STATUS_METHOD: &str = "ui_status_with_control";
pub(super) const STATUS_METHOD: &str = "control_status";
pub(super) const MAX_REPLY: usize = 512;
pub(super) const MAX_UI_STATUS_REPLY: usize = super::coarse_status::MAX_RESPONSE + MAX_REPLY;

/// Identifies a resident instance and the control state observed by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRevision {
    instance: [u8; 16],
    generation: u64,
}

impl ControlRevision {
    pub fn new_instance() -> std::io::Result<Self> {
        let mut instance = [0; 16];
        getrandom::fill(&mut instance)
            .map_err(|_| std::io::Error::other("OS randomness unavailable"))?;
        Ok(Self {
            instance,
            generation: 0,
        })
    }

    pub fn next(self) -> Self {
        Self {
            generation: self
                .generation
                .checked_add(1)
                .expect("control generation exhausted"),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlTarget {
    PauseFull,
    Resume,
}

impl ControlTarget {
    pub(super) const fn method(self) -> &'static str {
        match self {
            Self::PauseFull => "pause_full",
            Self::Resume => "resume",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlState {
    Running,
    Pausing,
    Paused,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlStatus {
    pub revision: ControlRevision,
    pub state: ControlState,
    #[serde(with = "super::coarse_status::Freshness")]
    pub heartbeat: PerceptionFreshness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlRejectReason {
    Stale,
    Policy,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlReply {
    Completed,
    Waiting,
    Rejected(ControlRejectReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlRequest {
    pub target: ControlTarget,
    pub revision: ControlRevision,
}

pub trait ControlHandler: Send + Sync {
    fn status(&self) -> Option<ControlStatus>;
    fn set_target(&self, request: ControlRequest) -> ControlReply;
    fn workspace_suggestions(
        &self,
        _command: super::SuggestionCommand,
    ) -> Option<super::SuggestionStatus> {
        None
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    method: ControlTarget,
    revision: ControlRevision,
}

impl ControlFrame {
    pub(super) fn into_request(self) -> ControlRequest {
        ControlRequest {
            target: self.method,
            revision: self.revision,
        }
    }
}

impl<C: Connector> ReadClient<C> {
    pub fn control_status(&self) -> Option<ControlStatus> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(STATUS_METHOD, MAX_REPLY)? {
            View::ControlStatus(status) => Some(status),
            _ => None,
        }
    }

    pub fn set_control_target(&self, request: ControlRequest) -> Option<ControlReply> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = ControlFrame {
            version: VERSION,
            token: self.token,
            method: request.target,
            revision: request.revision,
        };
        match self.exchange(frame, self.timeout, MAX_REPLY).ok()? {
            View::ControlReply(reply) => Some(reply),
            _ => None,
        }
    }
}
