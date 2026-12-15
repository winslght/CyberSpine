use crate::{Connector, ReadClient, Role, View};
use serde::{Deserialize, Serialize};

pub(super) const METHOD: &str = "request_workspace_resume";
pub(super) const MAX_REPLY: usize = 4096;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceResumeReply {
    NotEnabled,
    Unavailable,
    RecordingUnavailable,
    NoRecentLock,
    NoMatchingActivity,
    AlreadyPending,
    NoReview,
    WorkspaceUnavailable,
    Ready {
        app: String,
        foreground_ms: u64,
        workspace: String,
    },
}

/// Prepares an ordinary proposal in response to a local user's request.
pub trait WorkspaceResumeHandler: Send + Sync {
    fn request_workspace_resume(&self) -> WorkspaceResumeReply;
}

impl<C: Connector> ReadClient<C> {
    pub fn request_workspace_resume(&self) -> Option<WorkspaceResumeReply> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(METHOD, MAX_REPLY)? {
            View::WorkspaceResume(reply) => Some(reply),
            _ => None,
        }
    }
}
