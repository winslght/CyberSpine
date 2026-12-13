use crate::{Advice, DraftHandoff, DraftHandoffError, Error, build_draft_handoff, wire};
use cyberspine_disclosure::{TaintSet, Verdict};

const DRAFT_RULES: &str = concat!(
    "Use only the supplied draft as evidence. Do not invent facts or use tools. ",
    "Return one JSON object with \"authority\":\"no_execution_authority\" and a ",
    "\"recommendations\" array of zero to two distinct values, in priority order, ",
    "chosen from \"review_evidence\" and \"ask_user\". Return no other fields."
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftRequestError {
    Handoff(DraftHandoffError),
    InvalidModel,
    DisclosureBlocked,
    TooLarge,
}

/// Build a non-streaming DeepSeek JSON body from the bounded, disclosure-checked
/// handoff. The caller classifies draft age at build time. A later dispatch needs
/// its own freshness check and disclosure approval.
pub fn shape_draft_request(
    draft: Option<DraftHandoff>,
    model: &str,
) -> Result<Vec<u8>, DraftRequestError> {
    if !wire::valid_brief_model(model)
        || model.contains([':', '/'])
        || !model.as_bytes()[0].is_ascii_alphanumeric()
    {
        return Err(DraftRequestError::InvalidModel);
    }
    if !TaintSet::allows_plan(|gate| {
        gate.check_text(model) == Verdict::Allow && gate.check_text(DRAFT_RULES) == Verdict::Allow
    }) {
        return Err(DraftRequestError::DisclosureBlocked);
    }
    let handoff = build_draft_handoff(draft).map_err(DraftRequestError::Handoff)?;
    let body = wire::brief_chat_request(model, DRAFT_RULES, &handoff, None)
        .to_string()
        .into_bytes();
    if body.len() > wire::MAX_BRIEF_REQUEST_BYTES {
        return Err(DraftRequestError::TooLarge);
    }
    Ok(body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftResponseError {
    Empty,
    Malformed,
    Refused,
}

/// Recover ordered advisory values from a complete DeepSeek JSON response.
/// Empty content and an empty recommendation list both yield `Empty`.
/// Errors carry only the category. Returned advice conveys no authorization.
pub fn parse_draft_response(bytes: &[u8]) -> Result<Vec<Advice>, DraftResponseError> {
    let content = wire::draft_reply_text(bytes).map_err(|error| match error {
        Error::ProviderRefusal => DraftResponseError::Refused,
        _ => DraftResponseError::Malformed,
    })?;
    let content = content
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .ok_or(DraftResponseError::Empty)?;
    let recommendations =
        wire::parse_recommendations(content).map_err(|_| DraftResponseError::Malformed)?;
    if recommendations.is_empty() {
        return Err(DraftResponseError::Empty);
    }
    Ok(recommendations)
}

#[cfg(test)]
mod tests;
