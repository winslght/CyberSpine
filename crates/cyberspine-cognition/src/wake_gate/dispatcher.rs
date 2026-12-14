//! A provider-independent advisory seat for the resident's coarse situation poll.

use super::CoarseContext;
use super::situation::{
    EscalationDraft, SituationAssessment, SituationDecision, SituationJudge, SituationReason,
    SituationTelemetry,
};
use crate::cognition_loop::Backoff;
use cyberspine_core::TimestampMs;

const TIMEOUT_MS: TimestampMs = 2_000;
const MIN_REQUEST_INTERVAL_MS: TimestampMs = 10_000;
const MAX_REPLY_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatcherBudget {
    /// Exclusive deadline on the resident's monotonic clock, capped by sample validity.
    pub deadline_ms: TimestampMs,
    /// Upper bound for the advisory value extracted by the adapter.
    pub max_reply_bytes: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub struct DispatcherRequest {
    requested_at_ms: TimestampMs,
    context: CoarseContext,
    budget: DispatcherBudget,
}

impl DispatcherRequest {
    /// The complete dynamic input for the fixed question "What attention level
    /// does this coarse situation warrant?" Keep request bookkeeping local.
    pub fn context(&self) -> CoarseContext {
        self.context
    }

    pub fn budget(&self) -> DispatcherBudget {
        self.budget
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatcherFailure {
    Unavailable,
    Timeout,
    Malformed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatcherFallback {
    DisclosureDenied,
    Ineligible,
    BudgetExhausted,
    Backoff,
    Superseded,
    Failed(DispatcherFailure),
}

impl DispatcherFallback {
    pub const fn code(self) -> &'static str {
        match self {
            Self::DisclosureDenied => "disclosure_denied",
            Self::Ineligible => "ineligible",
            Self::BudgetExhausted => "budget_exhausted",
            Self::Backoff => "backoff",
            Self::Superseded => "superseded",
            Self::Failed(DispatcherFailure::Unavailable) => "unavailable",
            Self::Failed(DispatcherFailure::Timeout) => "timeout",
            Self::Failed(DispatcherFailure::Malformed) => "malformed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatcherDisposition {
    Agreed,
    Vetoed,
    RulesOnly(DispatcherFallback),
}

#[derive(Debug, Eq, PartialEq)]
pub struct DispatcherStep {
    pub assessment: SituationAssessment,
    pub draft: Option<EscalationDraft>,
    pub request: Result<DispatcherRequest, DispatcherFallback>,
}

#[derive(Debug, Default)]
pub struct DispatcherSeat {
    judge: SituationJudge,
    retry: Backoff,
    last_request_ms: Option<TimestampMs>,
    pending: Option<(CoarseContext, SituationAssessment)>,
}

impl DispatcherSeat {
    /// Break observation continuity while preserving transport limits and backoff.
    pub fn interrupt(&mut self, now: TimestampMs) {
        self.judge
            .step_with_telemetry(now, SituationTelemetry::Unavailable, false);
        self.pending = None;
    }

    /// Advance on every new coarse sample. Consume the assessment and draft
    /// immediately. A change in eligibility, context, or assessment supersedes
    /// outstanding advice.
    ///
    /// Set `disclosure_allowed` only when the resident's disclosure gate has
    /// admitted the exact coarse context for this destination. Schedule at most
    /// one attempt per request, using its deadline for transport and cancellation.
    pub fn step(
        &mut self,
        now: TimestampMs,
        telemetry: SituationTelemetry,
        dismissal_cooldown_active: bool,
        disclosure_allowed: bool,
    ) -> DispatcherStep {
        let (assessment, draft) =
            self.judge
                .step_with_telemetry_and_draft(now, telemetry, dismissal_cooldown_active);
        let request = self.request(
            now,
            telemetry,
            assessment,
            dismissal_cooldown_active,
            disclosure_allowed,
        );
        DispatcherStep {
            assessment,
            draft,
            request,
        }
    }

    fn request(
        &mut self,
        now: TimestampMs,
        telemetry: SituationTelemetry,
        assessment: SituationAssessment,
        dismissal_cooldown_active: bool,
        disclosure_allowed: bool,
    ) -> Result<DispatcherRequest, DispatcherFallback> {
        use DispatcherFallback::*;

        if !disclosure_allowed {
            self.pending = None;
            return Err(DisclosureDenied);
        }
        // These reasons require fresh, known, online, unlocked, non-long-idle context.
        if dismissal_cooldown_active
            || !matches!(
                assessment.reason,
                SituationReason::ContextClear | SituationReason::Recovering
            )
        {
            self.pending = None;
            return Err(Ineligible);
        }
        let SituationTelemetry::Sample {
            context,
            valid_until_ms,
        } = telemetry
        else {
            self.pending = None;
            return Err(Ineligible);
        };
        if self.pending != Some((context, assessment)) {
            self.pending = None;
        }
        if self.retry.blocked(now) {
            return Err(Backoff);
        }
        if self
            .last_request_ms
            .is_some_and(|last| now.saturating_sub(last) < MIN_REQUEST_INTERVAL_MS)
        {
            return Err(BudgetExhausted);
        }

        self.last_request_ms = Some(now);
        self.pending = Some((context, assessment));
        Ok(DispatcherRequest {
            requested_at_ms: now,
            context,
            budget: DispatcherBudget {
                deadline_ms: valid_until_ms.min(now.saturating_add(TIMEOUT_MS)),
                max_reply_bytes: MAX_REPLY_BYTES,
            },
        })
    }

    /// Complete on the originating seat, using the same monotonic clock as
    /// `step`. The adapter extracts a single advisory value and maps transport,
    /// envelope, and decoding failures to the corresponding closed failure code.
    /// A completion produces diagnostic metadata only.
    pub fn finish(
        &mut self,
        now: TimestampMs,
        request: DispatcherRequest,
        reply: Result<&[u8], DispatcherFailure>,
    ) -> DispatcherDisposition {
        use DispatcherDisposition::*;
        use DispatcherFailure::*;

        if self.last_request_ms != Some(request.requested_at_ms) {
            return RulesOnly(DispatcherFallback::Superseded);
        }
        let Some((_, assessment)) = self.pending.take() else {
            return RulesOnly(DispatcherFallback::Superseded);
        };
        if now < request.requested_at_ms {
            return RulesOnly(DispatcherFallback::Superseded);
        }
        let advice = if now >= request.budget.deadline_ms {
            Err(Timeout)
        } else {
            reply.and_then(decode_advice)
        };
        match advice {
            Ok(advice) => {
                self.retry = Backoff::default();
                if advice == assessment { Agreed } else { Vetoed }
            }
            Err(failure) => {
                self.retry.fail(now);
                RulesOnly(DispatcherFallback::Failed(failure))
            }
        }
    }
}

// Only the complete, specified judgment/reason pairs are admitted. Matching full
// byte strings also rejects oversize values and trailing or embedded content.
fn decode_advice(value: &[u8]) -> Result<SituationAssessment, DispatcherFailure> {
    use SituationDecision::*;
    use SituationReason::*;

    if value.len() > MAX_REPLY_BYTES {
        return Err(DispatcherFailure::Malformed);
    }
    let (decision, reason) = match value {
        b"quiet:context_clear" => (Quiet, ContextClear),
        b"watch:offline_observed" => (Watch, OfflineObserved),
        b"watch:recovering" => (Watch, Recovering),
        b"escalate:offline_sustained" => (Escalate, OfflineSustained),
        b"unjudged:unknown_context" => (Unjudged, UnknownContext),
        _ => return Err(DispatcherFailure::Malformed),
    };
    Ok(SituationAssessment { decision, reason })
}
