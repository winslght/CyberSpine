//! Bridges a UI submission to the resident's existing authenticated Ask client.

use crate::{AskReply, ClientFailure, Connector, ReadClient, Role};
use cyberspine_ui::ask::{
    AskAnswer, AskError, AskReply as UiReply, AskRequestId, AskState, AskSubmission,
};
use std::time::Duration;

/// Deliver on the UI event loop with its current monotonic time.
#[must_use]
pub struct AskCompletion {
    request_id: AskRequestId,
    reply: UiReply,
}

impl AskCompletion {
    pub fn deliver(self, state: &mut AskState, now_ms: u64) -> Result<(), AskError> {
        state.receive_reply(self.request_id, self.reply, now_ms)
    }
}

impl<C: Connector> ReadClient<C> {
    /// Run one submission on the host's blocking executor using a UI-role client.
    /// Sample `now_ms` from the submission clock just before dispatch.
    /// Local cancellation retires the UI request. An in-flight exchange can
    /// still finish, and delivery of that completion checks the original ID
    /// and deadline. The host owns worker scheduling and shutdown.
    pub fn dispatch_ask(&self, submission: AskSubmission, now_ms: u64) -> AskCompletion {
        let remaining_ms = submission.remaining_ms(now_ms).min(submission.deadline_ms);
        let reply = if self.role != Role::Ui {
            UiReply::Unavailable
        } else if remaining_ms == 0 {
            UiReply::TimedOut
        } else {
            match self.ask_result(
                &submission.query.text,
                submission.query.include_context,
                Duration::from_millis(remaining_ms),
            ) {
                Ok(AskReply::Answered {
                    text,
                    context_used,
                    fields_dropped,
                }) => UiReply::Answered(AskAnswer {
                    text,
                    context_used,
                    fields_dropped,
                }),
                Ok(AskReply::Denied) => UiReply::Denied,
                Ok(AskReply::Busy) => UiReply::Busy,
                Ok(AskReply::TimedOut) | Err(ClientFailure::TimedOut) => UiReply::TimedOut,
                Ok(AskReply::Unavailable) | Err(ClientFailure::Unavailable) => UiReply::Unavailable,
                Err(ClientFailure::Malformed) => UiReply::Malformed,
            }
        };
        AskCompletion {
            request_id: submission.request_id,
            reply,
        }
    }
}
