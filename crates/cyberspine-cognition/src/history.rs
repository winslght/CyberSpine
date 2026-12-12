//! Local-only advisory pass. History never joins the live evidence ID set.
use super::{
    ContextSnapshot, Error, Evidence, Limits, LocalMindInput, LocalMindOutput, TimestampMs,
};

/// Admission metadata only, with no fact ID, payload or authority.
#[derive(Debug, PartialEq, Eq)]
pub struct HistoricalEvidence {
    pub kind: &'static str,
    pub text: String,
}

/// Explicit opt-in. Existing providers do not receive history.
pub trait HistoricalMind {
    fn reflect(
        &mut self,
        live: LocalMindInput<'_>,
        history: &[HistoricalEvidence],
    ) -> Result<LocalMindOutput, Error>;
}

/// One synchronous pass. Never cache a history-derived summary across
/// expiry, policy changes or clearance boundaries. No top brain is involved.
pub fn reflect(
    now: TimestampMs,
    snapshot: &ContextSnapshot,
    history: &[HistoricalEvidence],
    mind: &mut dyn HistoricalMind,
) -> Result<LocalMindOutput, Error> {
    let evidence = Evidence::check(snapshot, now)?;
    let limits = Limits::default();
    let output = mind.reflect(
        LocalMindInput {
            snapshot,
            prior_summary: None,
            limits,
        },
        history,
    )?;
    evidence.check_output(&output, limits)?;
    if output.escalation.is_some() {
        return Err(Error::InvalidOutput);
    }
    Ok(output)
}
