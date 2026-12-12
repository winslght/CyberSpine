use cyberspine_agent::{
    Error, ResidentController,
    resident::{Clock, DropAudit, Sensor, SensorDescriptor, SourceId},
};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use serde_json::json;
use std::time::Duration;

pub const CLOCK: Clock = Clock {
    unix_ms: 1_700_000_000_000,
    offset_minutes_east: 0,
};

pub const CANARY: &str = "private-canary";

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
            reading("power_detail", PrivacyLevel::Sensitive, CANARY),
        ])
    }
}

pub fn start() -> Result<ResidentController<Vec<DropAudit>>, Error> {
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
