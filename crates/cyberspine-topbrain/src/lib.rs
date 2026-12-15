//! Advisory planning and disclosure-gated Chat Completions transports.
mod brief;
pub mod deepseek;
pub mod dialogue;
mod draft_handoff;
mod endpoint;
mod http;
mod transport;
mod wire;
pub use brief::*;
pub use draft_handoff::{
    DraftAge, DraftCategory, DraftDuration, DraftHandoff, DraftHandoffError, DraftReason,
    MAX_DRAFT_HANDOFF_BYTES, build_draft_handoff,
};
pub use endpoint::{API_KEY_ENV, BASE_URL_ENV, EnvHttp, MODEL_ENV};
pub use http::{LoopbackHttp, SecretProvider};
pub use transport::*;
pub use wire::{Api, BriefPlan, parse_response, shape_request};

pub use cyberspine_cognition::{Advice, Claim, TopBrainResponse as Plan};
use cyberspine_cognition::{Limits, PLAN_WINDOW_MS, TopBrainRequest};
use cyberspine_core::{Availability, PrivacyLevel, TimestampMs};
use cyberspine_disclosure::{PlanScope, TaintSet, Verdict};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotConfigured,
    InvalidConfiguration,
    Privacy,
    DisclosureBlocked,
    BriefDisclosureBlocked(BriefDisclosureBlock),
    InvalidInput,
    InvalidEvidence,
    StaleEvidence,
    TooLarge,
    InvalidEnvelope,
    ProviderRefusal,
    HttpStatus,
    MissingCredential,
    InvalidCredential,
    InvalidPlan,
    EmptySummary,
    SummaryControlCharacter,
    ForbiddenAction,
    Expired,
    InvalidBudget,
    Cancelled,
    Timeout,
    Offline,
    Unavailable,
    Transient,
    ProviderMismatch,
    InvalidDispatch,
    Replayed,
}

#[derive(Serialize)]
struct Reading<'a> {
    #[serde(skip)]
    fact_id: &'a str,
    reference: usize,
    kind: &'a str,
    availability: Availability,
}

/// References index the original request's evidence in order. Keep local IDs
/// out of the wire representation. The resident must approve question and kinds.
pub struct Projection<'a> {
    scope: PlanScope,
    question: &'a str,
    confidence_milli: u16,
    readings: Vec<Reading<'a>>,
    send_until_ms: TimestampMs,
    valid_until_ms: TimestampMs,
    created_ms: TimestampMs,
    max_proposals: usize,
}

impl<'a> Projection<'a> {
    pub fn new(request: TopBrainRequest<'a>, now: TimestampMs) -> Result<Self, Error> {
        let facts = request.evidence;
        if facts
            .iter()
            .any(|f| !f.privacy.may_enter_context(PrivacyLevel::Internal))
        {
            return Err(Error::Privacy);
        }
        let e = request.escalation;
        let caps = Limits::default();
        if e.question.trim().is_empty()
            || e.question.len() > caps.summary_bytes.min(request.limits.summary_bytes)
            || e.confidence_milli > 1000
            || facts.is_empty()
            || facts.len() > 16
        {
            return Err(Error::InvalidInput);
        }
        if !TaintSet::allows_plan(|gate| {
            gate.check_text(&e.question) == Verdict::Allow
                && facts
                    .iter()
                    .all(|f| gate.check_kind(&f.kind) == Verdict::Allow)
        }) {
            return Err(Error::DisclosureBlocked);
        }
        let ids = &e.evidence_fact_ids;
        let unique: BTreeSet<_> = facts.iter().map(|f| &f.id).collect();
        if unique.len() != facts.len()
            || ids.len() != facts.len()
            || ids.iter().collect::<BTreeSet<_>>() != unique
        {
            return Err(Error::InvalidEvidence);
        }
        let deadline = request.requested_at_ms.saturating_add(PLAN_WINDOW_MS);
        if now < request.requested_at_ms || now >= deadline {
            return Err(Error::Expired);
        }
        let mut until = deadline;
        for f in &facts {
            if f.validate().is_err() {
                return Err(Error::InvalidInput);
            }
            if f.observed_at_ms > now || f.is_expired_at(now) {
                return Err(Error::StaleEvidence);
            }
            if let Some(end) = f.valid_until_ms {
                until = until.min(end)
            }
        }
        let readings = facts
            .into_iter()
            .enumerate()
            .map(|(reference, f)| Reading {
                fact_id: &f.id,
                reference,
                kind: &f.kind,
                availability: f.availability,
            })
            .collect();
        Ok(Self {
            scope: PlanScope::current(),
            question: &e.question,
            confidence_milli: e.confidence_milli,
            readings,
            send_until_ms: until,
            valid_until_ms: deadline,
            created_ms: now,
            max_proposals: caps.max_tasks.min(request.limits.max_tasks),
        })
    }

    fn check_send(&self, now: TimestampMs) -> Result<(), Error> {
        if now < self.created_ms || now >= self.send_until_ms {
            Err(Error::StaleEvidence)
        } else {
            Ok(())
        }
    }
}
