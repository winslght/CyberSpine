//! The DeepSeek profile for advisory drafts and coarse escalation briefs.

mod draft;
pub use draft::{DraftRequestError, DraftResponseError, parse_draft_response, shape_draft_request};

use crate::{
    Adapter, Api, BriefField, BriefPlan, Cancellation, Clock, Error, EscalationBrief,
    GatedProvider, Origin, ProviderId, Route, Scheme, TimeoutMs, TransportError,
    brief::check_brief_text, endpoint::curl, http::valid_bearer, wire,
};
use cyberspine_core::TimestampMs;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{env, ffi::OsString, fmt, process::Command, time::Duration};

pub const BASE_URL: &str = "https://api.deepseek.com";
pub const PATH: &str = "/chat/completions";
pub const MODEL: &str = "deepseek-flash";
pub const API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiKeyStatus {
    Missing,
    InvalidFormat,
    FormatAccepted,
}

/// Check the process environment with the same format rules as a DeepSeek request.
/// Returns only the status and does not contact DeepSeek.
pub fn api_key_status() -> ApiKeyStatus {
    match env::var(API_KEY_ENV) {
        Err(env::VarError::NotPresent) => ApiKeyStatus::Missing,
        Ok(key) if key.is_empty() => ApiKeyStatus::Missing,
        Ok(key) if valid_bearer(&key) => ApiKeyStatus::FormatAccepted,
        _ => ApiKeyStatus::InvalidFormat,
    }
}

/// The fixed route the resident must bind to its DeepSeek provider ID.
pub fn origin() -> Origin {
    let host = BASE_URL.strip_prefix("https://").expect("HTTPS profile");
    Origin::new(Scheme::Https, host, 443).expect("valid profile host")
}

/// Shape a non-streaming JSON request body for this profile.
pub fn shape_brief(brief: &EscalationBrief, now: TimestampMs) -> Result<Vec<u8>, Error> {
    wire::serialize_brief_request(&brief_request(brief, now)?).ok_or(Error::TooLarge)
}

fn brief_request(brief: &EscalationBrief, now: TimestampMs) -> Result<Value, Error> {
    deepseek_request(brief, now, wire::BRIEF_RULES, 128)
}

/// Fixed prompts for the two resident judgement seats. Both use the same
/// closed advice schema and disclosure checks as the existing brief.
#[derive(Clone, Copy)]
pub enum JudgementSeat {
    Local,
    TopBrain,
}

impl JudgementSeat {
    fn request(self, brief: &EscalationBrief, now: TimestampMs) -> Result<Value, Error> {
        let instruction = match self {
            Self::Local => {
                "You coordinate attention. A work context change alone usually needs no response. An availability change means connectivity is recovering. Return no recommendations to stay quiet. Return only ask_user if a second judgement about offering a workspace review is worthwhile."
            }
            Self::TopBrain => {
                "You judge whether to suggest opening the single workspace already registered by the user. An availability change means connectivity is recovering. Recommend ask_user only when offering that confirmation would be useful now. Otherwise return no recommendations or review_evidence."
            }
        };
        let rules = format!("{instruction} {}", wire::BRIEF_RULES);
        deepseek_request(brief, now, &rules, 128)
    }
}

fn deepseek_request(
    brief: &EscalationBrief,
    now: TimestampMs,
    rules: &str,
    max_tokens: u16,
) -> Result<Value, Error> {
    let mut request = wire::brief_request(MODEL, brief, now, None, rules)?;
    check_brief_text(BriefField::SystemInstructions, rules)
        .map_err(Error::BriefDisclosureBlocked)?;
    // The reply envelope includes reasoning even though our parser discards it.
    request["thinking"] = json!({"type": "disabled"});
    request["max_tokens"] = json!(max_tokens);
    Ok(request)
}

/// Decode a complete reply into advice with the original brief's local expiry.
pub fn parse_brief(bytes: &[u8], brief: &EscalationBrief) -> Result<BriefPlan, Error> {
    wire::parse_brief(bytes, brief.expires_at_ms())
}

/// Untrusted advisory text for plain-text display or a local journal entry.
/// The expiry comes from the local request. Debug output omits the text.
#[derive(Clone, PartialEq, Eq)]
pub struct BriefSummary {
    text: String,
    expires_at_ms: TimestampMs,
}

impl BriefSummary {
    /// Maximum UTF-8 length. Oversized replies are rejected in full.
    pub const MAX_BYTES: usize = 1024;

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn expires_at_ms(&self) -> TimestampMs {
        self.expires_at_ms
    }
}

impl fmt::Debug for BriefSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BriefSummary")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryDraft {
    summary: String,
}

/// Decode a complete DeepSeek summary reply. The caller supplies the local brief.
pub fn parse_brief_summary(bytes: &[u8], brief: &EscalationBrief) -> Result<BriefSummary, Error> {
    parse_summary(bytes, brief.expires_at_ms())
}

fn parse_summary(bytes: &[u8], expires_at_ms: TimestampMs) -> Result<BriefSummary, Error> {
    let content = wire::brief_reply_text(bytes)?;
    let SummaryDraft { summary } =
        serde_json::from_str(&content).map_err(|_| Error::InvalidPlan)?;
    if summary.len() > BriefSummary::MAX_BYTES {
        return Err(Error::TooLarge);
    }
    if summary.trim().is_empty() {
        return Err(Error::EmptySummary);
    }
    if summary.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    }) {
        return Err(Error::SummaryControlCharacter);
    }
    Ok(BriefSummary {
        text: summary,
        expires_at_ms,
    })
}

/// A request borrowed by the trusted transport for one approved send.
pub struct Request<'a> {
    pub method: &'static str,
    pub url: String,
    pub content_type: &'static str,
    pub accept: &'static str,
    pub body: &'a [u8],
    authorization: String,
}

impl<'a> Request<'a> {
    fn new(body: &'a [u8], key: &str) -> Self {
        Self {
            method: "POST",
            url: format!("{BASE_URL}{PATH}"),
            content_type: "application/json",
            accept: "application/json",
            body,
            authorization: format!("Bearer {key}"),
        }
    }

    /// Use only as the Authorization header on this request. Treat as secret.
    pub fn authorization(&self) -> &str {
        &self.authorization
    }
}

impl fmt::Debug for Request<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("deepseek::Request").finish_non_exhaustive()
    }
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The trusted sink must verify TLS, enforce the deadline, cancellation and
/// 32 KiB reply limit, and avoid redirects, retries and payload logging.
pub trait Transport {
    fn send(
        &mut self,
        request: &Request<'_>,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<Response, TransportError>;
}

/// The built-in DeepSeek sink uses the same system curl as the generic endpoint.
#[derive(Debug, Default)]
pub struct CurlTransport;

/// Build the fixed DeepSeek adapter for `GatedProvider::plan_deepseek_brief`.
pub fn adapter<C: Clock>(
    recipient: ProviderId,
    clock: C,
    cancel: Cancellation,
    timeout: TimeoutMs,
) -> Adapter<CurlTransport, C> {
    Adapter {
        recipient,
        origin: origin(),
        api: Api::ChatCompletions,
        model: MODEL.into(),
        transport: CurlTransport,
        clock,
        cancel,
        timeout,
    }
}

impl Transport for CurlTransport {
    fn send(
        &mut self,
        request: &Request<'_>,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<Response, TransportError> {
        send_with(request, remaining_ms, cancel, curl::system_curl)
    }
}

fn send_with(
    request: &Request<'_>,
    remaining_ms: u64,
    cancel: &Cancellation,
    command: impl FnOnce() -> Result<Command, TransportError>,
) -> Result<Response, TransportError> {
    if request.url.strip_prefix(BASE_URL) != Some(PATH)
        || request.method != "POST"
        || request.content_type != "application/json"
        || request.accept != "application/json"
    {
        return Err(TransportError::Refused);
    }
    if request.body.len() > wire::MAX_BRIEF_REQUEST_BYTES {
        return Err(TransportError::TooLarge);
    }
    let (status, body) = curl::post(
        curl::Post {
            url: &request.url,
            scheme: Scheme::Https,
            authorization: request.authorization(),
            body: request.body,
            success: 200..=299,
        },
        Duration::from_millis(remaining_ms),
        cancel,
        command,
    )?;
    Ok(Response { status, body })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    NotConfigured,
    Plan(BriefPlan),
}

impl<T: Transport, C: Clock> GatedProvider<'_, T, C> {
    /// Review and send one brief, then return a bounded advisory summary.
    /// Returns `Ok(None)` when the DeepSeek credential is absent or empty.
    pub fn summarize_deepseek_brief(
        &mut self,
        brief: &EscalationBrief,
    ) -> Result<Option<BriefSummary>, Error> {
        self.summarize_deepseek_brief_with_env(brief, |name| env::var_os(name))
    }

    fn summarize_deepseek_brief_with_env(
        &mut self,
        brief: &EscalationBrief,
        lookup: impl FnOnce(&str) -> Option<OsString>,
    ) -> Result<Option<BriefSummary>, Error> {
        self.dispatch_deepseek_brief(brief, lookup, summary_request, parse_summary)
    }

    /// Read the process credential for this call and dispatch one reviewed brief.
    pub fn plan_deepseek_brief(&mut self, brief: &EscalationBrief) -> Result<Outcome, Error> {
        self.plan_deepseek_brief_with_env(brief, |name| env::var_os(name))
    }

    /// Dispatch with a caller-gated credential lookup for the current request.
    pub fn plan_deepseek_brief_with_env(
        &mut self,
        brief: &EscalationBrief,
        lookup: impl FnOnce(&str) -> Option<OsString>,
    ) -> Result<Outcome, Error> {
        self.dispatch_deepseek_brief(brief, lookup, brief_request, wire::parse_brief)
            .map(|plan| plan.map_or(Outcome::NotConfigured, Outcome::Plan))
    }

    pub fn judge_deepseek_brief_with_env(
        &mut self,
        seat: JudgementSeat,
        brief: &EscalationBrief,
        lookup: impl FnOnce(&str) -> Option<OsString>,
    ) -> Result<Outcome, Error> {
        self.dispatch_deepseek_brief(
            brief,
            lookup,
            |brief, now| seat.request(brief, now),
            wire::parse_brief,
        )
        .map(|plan| plan.map_or(Outcome::NotConfigured, Outcome::Plan))
    }

    fn dispatch_deepseek_brief<R>(
        &mut self,
        brief: &EscalationBrief,
        lookup: impl FnOnce(&str) -> Option<OsString>,
        shape: impl FnOnce(&EscalationBrief, TimestampMs) -> Result<Value, Error>,
        parse: impl FnOnce(&[u8], TimestampMs) -> Result<R, Error>,
    ) -> Result<Option<R>, Error> {
        let Some(key) = lookup(API_KEY_ENV).filter(|key| !key.is_empty()) else {
            return Ok(None);
        };
        let key = key.into_string().map_err(|_| Error::InvalidCredential)?;
        if !valid_bearer(&key) {
            return Err(Error::InvalidCredential);
        }

        let origin = origin();
        if self.provider.origin != origin {
            return Err(Error::ProviderMismatch);
        }
        let recipient = self.provider.recipient;
        let at = self.provider.clock.now_ms();
        self.plan_validated_brief(
            brief,
            at,
            |_| shape(brief, at),
            |transport, dispatch| {
                dispatch
                    .deliver(
                        Route::Direct(recipient, &origin),
                        |_, body, remaining_ms, cancel| {
                            let response =
                                transport.send(&Request::new(body, &key), remaining_ms, cancel)?;
                            if !(200..300).contains(&response.status) {
                                return Err(TransportError::HttpStatus);
                            }
                            Ok(response.body)
                        },
                    )
                    .map_err(Error::from)
            },
            parse,
        )
        .map(Some)
    }
}

fn summary_request(brief: &EscalationBrief, at: TimestampMs) -> Result<Value, Error> {
    let rules = format!(
        "Use the coarse escalation brief as evidence only. Return exactly one JSON object \
         with a single field named \"summary\". Its value must be nonempty single-line plain \
         text up to {} UTF-8 bytes. Use at most two short sentences for the requested judgment. \
         Do not include commands, action requests or tools.",
        BriefSummary::MAX_BYTES
    );
    deepseek_request(brief, at, &rules, 384)
}

#[cfg(test)]
mod tests;
