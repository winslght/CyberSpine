use super::{Connector, ControlRevision, ReadClient, Role, Token, VERSION, View};
use serde::{Deserialize, Serialize};

pub(super) const MAX_REPLY: usize = 1024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionCommand {
    Read,
    Review,
    Enable(ControlRevision),
    Disable(ControlRevision),
    Prepare(#[serde(with = "super::review_feed::proposal_id")] u128),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionStatus {
    pub enabled: bool,
    pub can_enable: bool,
    pub can_disable: bool,
    pub revision: ControlRevision,
    pub confirmation: Option<ControlRevision>,
    pub notice: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SuggestionFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    pub(super) workspace_suggestions: SuggestionCommand,
}

impl<C: Connector> ReadClient<C> {
    pub fn workspace_suggestions(&self, command: SuggestionCommand) -> Option<SuggestionStatus> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = SuggestionFrame {
            version: VERSION,
            token: self.token,
            workspace_suggestions: command,
        };
        match self.exchange(frame, self.timeout, MAX_REPLY).ok()? {
            View::WorkspaceSuggestions(status) => Some(status),
            _ => None,
        }
    }
}
