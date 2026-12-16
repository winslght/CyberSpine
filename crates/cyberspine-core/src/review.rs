//! Read-only workspace confirmation metadata. No action parameters or grants.
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requester {
    LocalMind,
    McpClient,
    TopBrain,
    PluginReflex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub proposal_id: u128,
    /// SHA-256 of the canonical proposal, independent of the private challenge.
    pub proposal_hash: [u8; 32],
    pub requested_by: Requester,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Approved,
    Rejected,
    Dismissed,
    Expired,
    Consumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending { remaining: Duration },
    Closed(Outcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceReview {
    pub identity: Identity,
    pub status: Status,
}
