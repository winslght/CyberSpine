//! The offline `deepseek` profile for coarse escalation briefs.

use crate::{BriefPlan, Error, EscalationBrief, wire};
use cyberspine_core::TimestampMs;

pub const BASE_URL: &str = "https://api.deepseek.com";
pub const PATH: &str = "/chat/completions";
pub const MODEL: &str = "deepseek-flash";

/// Shape a non-streaming JSON request body for this profile.
pub fn shape_brief(brief: &EscalationBrief, now: TimestampMs) -> Result<Vec<u8>, Error> {
    let request = wire::brief_request(MODEL, brief, now, None)?;
    let body = serde_json::to_vec(&request).map_err(|_| Error::InvalidInput)?;
    if body.len() > wire::MAX_BRIEF_REQUEST_BYTES {
        return Err(Error::TooLarge);
    }
    Ok(body)
}

/// Decode a complete reply into advice with the original brief's local expiry.
pub fn parse_brief(bytes: &[u8], brief: &EscalationBrief) -> Result<BriefPlan, Error> {
    wire::parse_brief(bytes, brief.expires_at_ms())
}

#[cfg(test)]
mod tests;
