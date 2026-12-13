//! In-memory Ask presentation. The host owns dispatch and supplies monotonic times.

use std::fmt;

pub const MAX_QUERY_BYTES: usize = 1024;
pub const MAX_DEADLINE_MS: u64 = 30_000;
pub const MAX_ANSWER_BYTES: usize = 8192;

#[derive(PartialEq, Eq)]
pub struct AskQuery {
    pub text: String,
    pub include_context: bool,
}

impl fmt::Debug for AskQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskQuery")
            .field("text", &"<redacted>")
            .field("include_context", &self.include_context)
            .finish()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct AskSubmission {
    pub request_id: u64,
    pub query: AskQuery,
    pub deadline_ms: u64,
}

/// An answer supplied by the host. Display it only through `AskPhase::Answered`,
/// after the model has checked the text.
#[derive(PartialEq, Eq)]
pub struct AskAnswer {
    pub text: String,
    pub context_used: bool,
    pub fields_dropped: usize,
}

impl fmt::Debug for AskAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskAnswer")
            .field("text", &"<redacted>")
            .field("context_used", &self.context_used)
            .field("fields_dropped", &self.fields_dropped)
            .finish()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AskReply {
    Answered(AskAnswer),
    Denied,
    Busy,
    TimedOut,
    Unavailable,
    Stale,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum AskPhase {
    #[default]
    Idle,
    Composing(AskQuery),
    Submitting {
        request_id: u64,
        expires_at_ms: u64,
    },
    Answered(AskAnswer),
    Denied,
    Busy,
    TimedOut {
        local: bool,
    },
    Unavailable,
    Stale,
    CancelledLocally,
    /// The matching reply arrived but its answer failed display checks.
    /// Terminal: the server sends one reply per request, so staying in
    /// `Submitting` would wait for a second reply that never comes.
    InvalidAnswer,
}

impl AskPhase {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle | Self::Composing(_) => "Ask",
            Self::Submitting { .. } => "Waiting for an answer",
            Self::Answered(_) => "Answered",
            Self::Denied => "Ask denied",
            Self::Busy => "Ask is busy",
            Self::TimedOut { local: false } => "Ask timed out",
            Self::TimedOut { local: true } => {
                "Stopped waiting after timeout. The request may still finish."
            }
            Self::Unavailable => "Ask unavailable",
            Self::Stale => "Ask is stale",
            Self::CancelledLocally => "Stopped waiting. The request may still finish.",
            Self::InvalidAnswer => "The answer could not be displayed",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AskError {
    InvalidPhase,
    EmptyQuery,
    QueryTooLong,
    InvalidDeadline,
    InvalidRequestId,
    ReplyDiscarded,
    InvalidAnswer,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct AskState {
    phase: AskPhase,
    last_request_id: u64,
    discarded_replies: u64,
}

impl AskState {
    pub fn phase(&self) -> &AskPhase {
        &self.phase
    }

    pub fn discarded_replies(&self) -> u64 {
        self.discarded_replies
    }

    /// Edit the draft or start a fresh one with context off.
    pub fn compose(&mut self, text: String) -> Result<(), AskError> {
        match &mut self.phase {
            AskPhase::Submitting { .. } => return Err(AskError::InvalidPhase),
            AskPhase::Composing(query) => query.text = text,
            _ => {
                self.phase = AskPhase::Composing(AskQuery {
                    text,
                    include_context: false,
                });
            }
        }
        Ok(())
    }

    pub fn set_include_context(&mut self, include_context: bool) -> Result<(), AskError> {
        let AskPhase::Composing(query) = &mut self.phase else {
            return Err(AskError::InvalidPhase);
        };
        query.include_context = include_context;
        Ok(())
    }

    /// Submit the draft with a strictly increasing, nonzero host request ID.
    /// IDs must stay unique for as long as old callbacks can reach this model.
    pub fn submit(
        &mut self,
        request_id: u64,
        deadline_ms: u64,
        now_ms: u64,
    ) -> Result<AskSubmission, AskError> {
        let AskPhase::Composing(query) = &mut self.phase else {
            return Err(AskError::InvalidPhase);
        };
        if query.text.len() > MAX_QUERY_BYTES {
            return Err(AskError::QueryTooLong);
        }
        if query.text.trim().is_empty() {
            return Err(AskError::EmptyQuery);
        }
        if !(1..=MAX_DEADLINE_MS).contains(&deadline_ms) {
            return Err(AskError::InvalidDeadline);
        }
        let expires_at_ms = now_ms
            .checked_add(deadline_ms)
            .ok_or(AskError::InvalidDeadline)?;
        if request_id <= self.last_request_id {
            return Err(AskError::InvalidRequestId);
        }
        let submission = AskSubmission {
            request_id,
            query: AskQuery {
                text: std::mem::take(&mut query.text),
                include_context: query.include_context,
            },
            deadline_ms,
        };
        self.phase = AskPhase::Submitting {
            request_id,
            expires_at_ms,
        };
        self.last_request_id = request_id;
        Ok(submission)
    }

    /// Abandon local display of the in-flight request. The host can still receive a reply.
    pub fn cancel(&mut self) -> Result<(), AskError> {
        if !matches!(self.phase, AskPhase::Submitting { .. }) {
            return Err(AskError::InvalidPhase);
        }
        self.phase = AskPhase::CancelledLocally;
        Ok(())
    }

    /// Remaining local budget. Zero means the deadline has been reached.
    pub fn remaining_ms(&self, now_ms: u64) -> Option<u64> {
        match self.phase {
            AskPhase::Submitting { expires_at_ms, .. } => {
                Some(expires_at_ms.saturating_sub(now_ms))
            }
            _ => None,
        }
    }

    pub fn expire(&mut self, now_ms: u64) -> Option<()> {
        if self.remaining_ms(now_ms) != Some(0) {
            return None;
        }
        self.phase = AskPhase::TimedOut { local: true };
        Some(())
    }

    /// Discard replies for inactive IDs and replies at or past the local deadline.
    /// The host calls `expire` to record local expiry, including when no reply arrives.
    pub fn receive_reply(
        &mut self,
        request_id: u64,
        reply: AskReply,
        now_ms: u64,
    ) -> Result<(), AskError> {
        if !matches!(self.phase, AskPhase::Submitting {
            request_id: current_id,
            expires_at_ms,
        } if request_id == current_id && now_ms < expires_at_ms)
        {
            self.discarded_replies = self.discarded_replies.saturating_add(1);
            return Err(AskError::ReplyDiscarded);
        }

        self.phase = match reply {
            AskReply::Answered(answer) => {
                // `\n` and `\t` are ordinary answer formatting (the app layer
                // allows them too); other controls and bidi/format marks are not.
                if answer.text.len() > MAX_ANSWER_BYTES
                    || answer.text.trim().is_empty()
                    || answer.text.chars().any(|c| {
                        (c.is_control() && c != '\n' && c != '\t')
                            || matches!(
                                c,
                                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                                    | '\u{2066}'..='\u{2069}' | '\u{feff}'
                            )
                    })
                {
                    self.phase = AskPhase::InvalidAnswer;
                    return Err(AskError::InvalidAnswer);
                }
                AskPhase::Answered(answer)
            }
            AskReply::Denied => AskPhase::Denied,
            AskReply::Busy => AskPhase::Busy,
            AskReply::TimedOut => AskPhase::TimedOut { local: false },
            AskReply::Unavailable => AskPhase::Unavailable,
            AskReply::Stale => AskPhase::Stale,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests;
