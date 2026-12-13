//! The DeepSeek profile and HTTPS boundary for coarse escalation briefs.

use crate::{
    Adapter, Api, BriefPlan, Cancellation, Clock, Error, EscalationBrief, GatedProvider, Origin,
    ProviderId, Route, Scheme, TimeoutMs, TransportError, endpoint::curl, http::valid_bearer, wire,
};
use cyberspine_core::TimestampMs;
use std::{env, ffi::OsString, fmt, process::Command, time::Duration};

pub const BASE_URL: &str = "https://api.deepseek.com";
pub const PATH: &str = "/chat/completions";
pub const MODEL: &str = "deepseek-flash";
pub const API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

/// The fixed route the resident must bind to its DeepSeek provider ID.
pub fn origin() -> Origin {
    let host = BASE_URL.strip_prefix("https://").expect("HTTPS profile");
    Origin::new(Scheme::Https, host, 443).expect("valid profile host")
}

/// Shape a non-streaming JSON request body for this profile.
pub fn shape_brief(brief: &EscalationBrief, now: TimestampMs) -> Result<Vec<u8>, Error> {
    let request = brief_request(brief, now)?;
    let body = serde_json::to_vec(&request).map_err(|_| Error::InvalidInput)?;
    if body.len() > wire::MAX_BRIEF_REQUEST_BYTES {
        return Err(Error::TooLarge);
    }
    Ok(body)
}

fn brief_request(brief: &EscalationBrief, now: TimestampMs) -> Result<serde_json::Value, Error> {
    wire::brief_request(MODEL, brief, now, None)
}

/// Decode a complete reply into advice with the original brief's local expiry.
pub fn parse_brief(bytes: &[u8], brief: &EscalationBrief) -> Result<BriefPlan, Error> {
    wire::parse_brief(bytes, brief.expires_at_ms())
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
    /// Read the process credential for this call and dispatch one reviewed brief.
    pub fn plan_deepseek_brief(&mut self, brief: &EscalationBrief) -> Result<Outcome, Error> {
        self.plan_deepseek_brief_with_env(brief, |name| env::var_os(name))
    }

    fn plan_deepseek_brief_with_env(
        &mut self,
        brief: &EscalationBrief,
        lookup: impl FnOnce(&str) -> Option<OsString>,
    ) -> Result<Outcome, Error> {
        let Some(key) = lookup(API_KEY_ENV).filter(|key| !key.is_empty()) else {
            return Ok(Outcome::NotConfigured);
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
            |_| brief_request(brief, at),
            |transport, dispatch| {
                dispatch
                    .deliver(
                        Route::Direct(recipient, &origin),
                        |_, body, remaining_ms, cancel| {
                            if body.len() > wire::MAX_BRIEF_REQUEST_BYTES {
                                return Err(TransportError::TooLarge);
                            }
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
        )
        .map(Outcome::Plan)
    }
}

#[cfg(test)]
mod tests;
