use cyberspine_agent::{
    Error, ResidentController,
    resident::{Clock, DropAudit, Sensor, SensorDescriptor, SourceId},
};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use serde_json::{Value, json};
use std::time::Duration;

const CLOCK: Clock = Clock {
    unix_ms: 1_700_000_000_000,
    offset_minutes_east: 0,
};

struct SyntheticPower(SensorDescriptor);

impl Sensor for SyntheticPower {
    fn descriptor(&self) -> &SensorDescriptor {
        &self.0
    }

    fn collect(&mut self, now: i64) -> Result<Vec<Fact>, String> {
        let reading = |kind: &str, privacy, value| Fact {
            id: format!("synthetic-{kind}"),
            source: self.0.id.clone(),
            kind: kind.into(),
            observed_at_ms: now,
            valid_until_ms: Some(now + 60_000),
            privacy,
            availability: Availability::Observed,
            dedupe_key: None,
            payload: json!({"value": value}),
        };
        Ok(vec![
            reading("power", PrivacyLevel::Internal, "online"),
            reading("power_detail", PrivacyLevel::Sensitive, "private-canary"),
        ])
    }
}

fn start() -> Result<ResidentController<Vec<DropAudit>>, Error> {
    let mut host = ResidentController::new(CLOCK, None, Duration::ZERO, Vec::new())?;
    host.start(CLOCK);
    let sensor = SyntheticPower(SensorDescriptor {
        id: "demo.power".into(),
        display_name: "Synthetic power".into(),
        capabilities: vec!["power".into(), "power_detail".into()],
        collected_fields: vec!["value".into()],
        never_collected_fields: vec![],
        privacy: PrivacyLevel::Internal,
        event_driven: false,
    });
    host.register(SourceId::Power, Box::new(sensor))?;
    host.set_enabled(CLOCK, SourceId::Power, true)?;
    Ok(host)
}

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
