//! Fixed in-memory demo. No caller-supplied sensor, settings or controller
//! can participate in the synthetic confirmation. Publication rotates the
//! revision before returning the controller.
use crate::{
    Error, ResidentController,
    resident::{Clock, Consent, DropAudit, Sensor, SensorDescriptor, SourceId},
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
        let mut facts = vec![
            reading("power", PrivacyLevel::Internal, "online"),
            reading("power_detail", PrivacyLevel::Sensitive, CANARY),
        ];
        if self.0.capabilities.iter().any(|kind| kind == CANARY) {
            facts.push(reading(CANARY, PrivacyLevel::Internal, "blocked-detail"));
        }
        Ok(facts)
    }
}

pub fn start() -> Result<ResidentController<Vec<DropAudit>>, Error> {
    start_at(CLOCK, false)
}

pub fn start_at(
    clock: Clock,
    include_tainted_kind: bool,
) -> Result<ResidentController<Vec<DropAudit>>, Error> {
    let mut host = ResidentController::new(clock, None, Duration::ZERO, Vec::new())?;
    host.start(clock);
    let mut capabilities = vec!["power".into(), "power_detail".into()];
    if include_tainted_kind {
        capabilities.push(CANARY.into());
        host.set_sensitive(vec![CANARY.into()])?;
    }
    let sensor = SyntheticPower(SensorDescriptor {
        id: "demo.power".into(),
        display_name: "Synthetic power".into(),
        capabilities,
        collected_fields: vec!["value".into()],
        never_collected_fields: vec![],
        privacy: PrivacyLevel::Internal,
        event_driven: false,
    });
    host.register(SourceId::Power, Box::new(sensor))?;
    // Synthetic data only. Keep this clock outside the one-minute mute.
    let minute = clock.unix_ms.div_euclid(60_000).rem_euclid(1440);
    let mut config = host
        .settings()
        .export()
        .replace("power=false", "power=true")
        .replace(
            "quiet_start_minute=1320",
            &format!("quiet_start_minute={}", (minute + 720) % 1440),
        )
        .replace(
            "quiet_end_minute=420",
            &format!("quiet_end_minute={}", (minute + 721) % 1440),
        );
    if !include_tainted_kind {
        config = config
            .replace("top_brain=false", "top_brain=true")
            .replace("inferences_per_minute=0", "inferences_per_minute=1");
    }
    let next = host
        .settings()
        .import(&config, Consent::Explicit)
        .map_err(|_| Error::Rejected)?;
    let reviewer = cyberspine_ui::settings_confirmation::SyntheticReviewer::default();
    host.generations.revision = reviewer.revision();
    let proof = host
        .review_settings(&next)?
        .simulate(&reviewer, clock.unix_ms);
    host.apply_settings(clock, next, proof)?;
    Ok(host)
}
