use super::*;
use cyberspine_core::review::{Identity, Outcome, Requester, Status, WorkspaceReview};
use std::time::Duration;

/// Card inputs from the same checked proposal and registry revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceConfirmation<'a> {
    pub review: WorkspaceReview,
    pub display_name: Option<&'a str>,
}

impl ApprovalBook {
    /// Resolve the registered label for this exact review. A missing label
    /// leaves the confirmation card's approve control disabled.
    pub fn workspace_confirmation(
        &self,
        challenge: &Challenge,
        now: TimestampMs,
    ) -> Result<WorkspaceConfirmation<'_>, Error> {
        let review = self.workspace_review(challenge, now)?;
        let registration = self.registry.registration(&challenge.snapshot.action)?;
        Ok(WorkspaceConfirmation {
            review,
            display_name: registration.display_name.as_deref(),
        })
    }

    /// Read a fresh, payload-free snapshot for a trusted controller. This never
    /// advances the ledger or drains events. Discard the display on any error.
    pub fn workspace_review(
        &self,
        challenge: &Challenge,
        now: TimestampMs,
    ) -> Result<WorkspaceReview, Error> {
        let records = self.ledger.records().map_err(|_| Error::Storage)?;
        History::replay(&records)?;
        if records.last().is_some_and(|record| record.at_ms > now) {
            return Err(Error::ClockRollback);
        }

        // Closed entries have left History::active. Check the original pending
        // binding even for those entries, in the same verified read transaction.
        let proposal = &challenge.snapshot;
        let matching = records.iter().rev().find(|r| r.id == proposal.id.0);
        let latest = matching.ok_or(Error::InvalidTransition)?;
        let binding = hex_digest(challenge.binding.as_bytes());
        let bound = records.iter().any(|r| {
            r.id == proposal.id.0
                && matches!(&r.metadata.transition,
                Transition::Pending { binding_hash, .. } if *binding_hash == binding)
        });
        let hash = hex_digest(&proposal.canonical());
        if !bound
            || latest.metadata.proposal_hash != hash
            || self.registry.revision != proposal.registry_revision
            || self.registry.identities(&proposal.action)? != proposal.identities
        {
            return Err(Error::BindingMismatch);
        }
        let status = match latest.metadata.transition {
            Transition::Proposed { .. } => return Err(Error::InvalidTransition),
            Transition::Pending { .. } if now >= proposal.expires_at_ms => {
                Status::Closed(Outcome::Expired)
            }
            Transition::Pending { .. } => Status::Pending {
                remaining: Duration::from_millis(proposal.expires_at_ms.abs_diff(now)),
            },
            Transition::Approved => Status::Closed(Outcome::Approved),
            Transition::Rejected { .. } => Status::Closed(Outcome::Rejected),
            Transition::Dismissed { .. } => Status::Closed(Outcome::Dismissed),
            Transition::Expired => Status::Closed(Outcome::Expired),
            Transition::Consumed => Status::Closed(Outcome::Consumed),
        };
        let requested_by = match proposal.source {
            Source::LocalMind => Requester::LocalMind,
            Source::McpClient => Requester::McpClient,
            Source::TopBrain => Requester::TopBrain,
            Source::PluginReflex => Requester::PluginReflex,
        };
        let mut proposal_hash = [0; 32];
        for (byte, pair) in proposal_hash
            .iter_mut()
            .zip(hash.as_bytes().as_chunks::<2>().0)
        {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).map_err(|_| Error::Storage)?, 16)
                .map_err(|_| Error::Storage)?;
        }
        Ok(WorkspaceReview {
            identity: Identity {
                proposal_id: proposal.id.0,
                proposal_hash,
                requested_by,
            },
            status,
        })
    }
}
