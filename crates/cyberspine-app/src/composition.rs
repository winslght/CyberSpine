use crate::synthetic::{CLOCK, start};
use cyberspine_agent::Error;
use serde_json::{Value, json};

pub fn run() -> Result<Value, Error> {
    let mut host = start()?;
    let admitted = host.poll(CLOCK)?;
    let before = host.verify_audit()?;
    let view = host.audited_snapshot(CLOCK)?;
    let verified = host.verify_audit()?;
    if admitted != 2
        || verified != before + 1
        || !cyberspine_mcp::shareable(&view, CLOCK.unix_ms)
        || !matches!(view.facts.as_slice(), [fact] if fact.id == "synthetic-power")
        || !view.hypotheses.is_empty()
    {
        return Err(Error::Rejected);
    }
    Ok(json!({
        "mode": "synthetic",
        "context_facts": view.facts.len(),
        "verified_audit_entries": verified,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_agent::resident::Pause;
    use cyberspine_core::PrivacyLevel;

    #[test]
    fn pause_blocks_collection_and_reads_even_with_cached_facts() {
        for pause in [Pause::Sensing, Pause::Full] {
            let mut host = start().unwrap();
            host.pause(CLOCK, pause);
            assert_eq!(host.poll(CLOCK).unwrap(), 0);
            assert!(host.audit().is_empty());
            host.resume(CLOCK);
            assert!(host.audited_snapshot(CLOCK).unwrap().facts.is_empty());
            assert_eq!(host.poll(CLOCK).unwrap(), 2);
            host.pause(CLOCK, pause);
            assert!(matches!(host.audited_snapshot(CLOCK), Err(Error::Rejected)));
        }
    }

    #[test]
    fn sensitive_reading_is_admitted_but_excluded_from_the_view() {
        let mut host = start().unwrap();
        assert_eq!(host.poll(CLOCK).unwrap(), 2);
        let view = host.audited_snapshot(CLOCK).unwrap();
        assert_eq!(view.facts.len(), 1);
        assert_eq!(view.facts[0].privacy, PrivacyLevel::Internal);
        assert!(
            !serde_json::to_string(&view)
                .unwrap()
                .contains("private-canary")
        );
    }
}
