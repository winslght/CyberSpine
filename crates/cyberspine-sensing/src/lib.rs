//! Sensor contracts and time-window integration.
//!
//! Operating-system calls live behind platform-specific modules. The common
//! sensor contracts, polling policy and fact aggregation are portable.

pub mod activity;
pub mod coalescing;
pub mod desktop;
pub mod measurement;
pub mod screen;
pub mod transitions;

use cyberspine_core::{Availability, Fact, PrivacyLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorDescriptor {
    pub id: String,
    pub display_name: String,
    pub capabilities: Vec<String>,
    pub collected_fields: Vec<String>,
    pub never_collected_fields: Vec<String>,
    pub privacy: PrivacyLevel,
    pub event_driven: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorHealth {
    pub sensor_id: String,
    pub enabled: bool,
    pub availability: Availability,
    /// Last collection containing at least one observed fact.
    pub last_success_at_ms: Option<TimestampMs>,
    pub last_error: Option<String>,
}

/// Report the best available capability. Silence is no observation.
pub fn batch_availability<'a>(facts: impl Iterator<Item = &'a Fact>) -> Availability {
    facts
        .map(|fact| fact.availability)
        .min_by_key(|value| match value {
            Availability::Observed => 0,
            Availability::TemporarilyUnavailable => 1,
            Availability::Unavailable => 2,
        })
        .unwrap_or(Availability::TemporarilyUnavailable)
}

/// `Send` so the resident can sit behind a mutex shared between the
/// polling loop and IPC serving; sensors are only ever collected under
/// that lock, never concurrently.
pub trait Sensor: Send {
    fn descriptor(&self) -> &SensorDescriptor;
    /// An empty batch means no observation. Report measured absence with
    /// an explicit Observed fact using the capability's absence value.
    fn collect(&mut self, now_ms: TimestampMs) -> Result<Vec<Fact>, String>;
}

pub struct SensorRegistry {
    sensors: Vec<Box<dyn Sensor>>,
    enabled: BTreeMap<String, bool>,
    health: BTreeMap<String, SensorHealth>,
}

impl Default for SensorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SensorRegistry {
    pub fn new() -> Self {
        Self {
            sensors: Vec::new(),
            enabled: BTreeMap::new(),
            health: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, sensor: Box<dyn Sensor>, enabled_by_default: bool) {
        let descriptor = sensor.descriptor().clone();
        self.enabled
            .insert(descriptor.id.clone(), enabled_by_default);
        self.health.insert(
            descriptor.id.clone(),
            SensorHealth {
                sensor_id: descriptor.id,
                enabled: enabled_by_default,
                availability: Availability::TemporarilyUnavailable,
                last_success_at_ms: None,
                last_error: None,
            },
        );
        self.sensors.push(sensor);
    }

    pub fn set_enabled(&mut self, sensor_id: &str, enabled: bool) -> bool {
        if !self.enabled.contains_key(sensor_id) {
            return false;
        }
        self.enabled.insert(sensor_id.to_owned(), enabled);
        if let Some(health) = self.health.get_mut(sensor_id) {
            health.enabled = enabled;
            if !enabled {
                health.availability = Availability::Unavailable;
            }
        }
        true
    }

    pub fn collect_all(&mut self, now_ms: TimestampMs) -> Vec<Fact> {
        self.collect_batches(now_ms)
            .into_iter()
            .flat_map(|(_, facts)| facts)
            .collect()
    }

    /// Keep the collector identity separate from the source claimed by a fact.
    /// Failed and empty polls both yield an empty batch for that sensor.
    pub fn collect_batches(&mut self, now_ms: TimestampMs) -> Vec<(String, Vec<Fact>)> {
        let mut batches = Vec::new();
        for sensor in &mut self.sensors {
            let sensor_id = sensor.descriptor().id.clone();
            if !self.enabled.get(&sensor_id).copied().unwrap_or(false) {
                continue;
            }
            match sensor.collect(now_ms) {
                Ok(sensor_facts) => {
                    if let Some(health) = self.health.get_mut(&sensor_id) {
                        // Report the best available capability in a mixed batch.
                        health.availability = batch_availability(sensor_facts.iter());
                        if health.availability == Availability::Observed {
                            health.last_success_at_ms = Some(now_ms);
                        }
                        health.last_error = None;
                    }
                    batches.push((sensor_id, sensor_facts));
                }
                Err(error) => {
                    batches.push((sensor_id.clone(), Vec::new()));
                    if let Some(health) = self.health.get_mut(&sensor_id) {
                        health.availability = Availability::TemporarilyUnavailable;
                        health.last_error = Some(error);
                    }
                }
            }
        }
        batches
    }

    pub fn health(&self) -> Vec<SensorHealth> {
        self.health.values().cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusSummary {
    pub window_start_ms: TimestampMs,
    pub window_end_ms: TimestampMs,
    pub attributed_ms_by_app: BTreeMap<String, i64>,
    pub unattributed_ms: i64,
    pub switch_count: usize,
}

/// Integrate foreground-app facts into focus durations.
///
/// This is fact aggregation only. It does not infer intent. Periods whose
/// availability is not `Observed`, or gaps before the first fact, are counted
/// as unattributed rather than guessed.
pub fn summarize_focus(
    facts: &[Fact],
    window_start_ms: TimestampMs,
    window_end_ms: TimestampMs,
) -> FocusSummary {
    let mut foreground = facts
        .iter()
        .filter(|fact| fact.kind == "foreground_app")
        .filter(|fact| fact.observed_at_ms < window_end_ms)
        .collect::<Vec<_>>();
    foreground.sort_by_key(|fact| fact.observed_at_ms);

    let mut attributed = BTreeMap::new();
    let mut unattributed_ms = 0;
    let mut switch_count = 0;
    let mut previous_app: Option<String> = None;

    if foreground.is_empty() {
        return FocusSummary {
            window_start_ms,
            window_end_ms,
            attributed_ms_by_app: attributed,
            unattributed_ms: window_end_ms.saturating_sub(window_start_ms).max(0),
            switch_count,
        };
    }

    let first_observed = foreground[0].observed_at_ms;
    if first_observed > window_start_ms {
        unattributed_ms += first_observed.min(window_end_ms) - window_start_ms;
    }

    for (index, fact) in foreground.iter().enumerate() {
        let segment_start = fact.observed_at_ms.max(window_start_ms);
        let segment_end = foreground
            .get(index + 1)
            .map(|next| next.observed_at_ms)
            .unwrap_or(window_end_ms)
            .min(window_end_ms);
        if segment_end <= segment_start {
            continue;
        }

        let app = fact
            .payload
            .get("app")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        if fact.availability != Availability::Observed || app.is_none() {
            unattributed_ms += segment_end - segment_start;
            previous_app = None;
            continue;
        }

        let app = app.expect("checked above");
        if previous_app.as_deref() != Some(app.as_str()) && previous_app.is_some() {
            switch_count += 1;
        }
        previous_app = Some(app.clone());
        *attributed.entry(app).or_insert(0) += segment_end - segment_start;
    }

    FocusSummary {
        window_start_ms,
        window_end_ms,
        attributed_ms_by_app: attributed,
        unattributed_ms,
        switch_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeSensor {
        descriptor: SensorDescriptor,
        should_fail: bool,
    }

    impl Sensor for FakeSensor {
        fn descriptor(&self) -> &SensorDescriptor {
            &self.descriptor
        }

        fn collect(&mut self, now_ms: TimestampMs) -> Result<Vec<Fact>, String> {
            if self.should_fail {
                return Err("simulated failure".into());
            }
            Ok(vec![Fact {
                id: format!("fact-{now_ms}"),
                source: self.descriptor.id.clone(),
                kind: "foreground_app".into(),
                observed_at_ms: now_ms,
                valid_until_ms: Some(now_ms + 1_000),
                privacy: PrivacyLevel::Internal,
                availability: Availability::Observed,
                dedupe_key: Some("Code.exe".into()),
                payload: json!({"app": "Code.exe"}),
            }])
        }
    }

    fn descriptor(id: &str) -> SensorDescriptor {
        SensorDescriptor {
            id: id.into(),
            display_name: id.into(),
            capabilities: vec!["foreground_app".into()],
            collected_fields: vec!["app".into()],
            never_collected_fields: vec!["window_title".into()],
            privacy: PrivacyLevel::Internal,
            event_driven: true,
        }
    }

    #[test]
    fn empty_polls_do_not_imply_measured_absence_or_refresh_success() {
        struct Polls(SensorDescriptor);
        impl Sensor for Polls {
            fn descriptor(&self) -> &SensorDescriptor {
                &self.0
            }

            fn collect(&mut self, now_ms: TimestampMs) -> Result<Vec<Fact>, String> {
                let availability = match now_ms {
                    2 => Availability::Observed,
                    4 => Availability::Unavailable,
                    _ => return Ok(vec![]),
                };
                Ok(vec![Fact {
                    id: format!("absence-{now_ms}"),
                    source: self.0.id.clone(),
                    kind: "foreground_app".into(),
                    observed_at_ms: now_ms,
                    valid_until_ms: None,
                    privacy: PrivacyLevel::Internal,
                    availability,
                    dedupe_key: None,
                    payload: json!({"app": null}),
                }])
            }
        }
        let mut registry = SensorRegistry::new();
        registry.register(Box::new(Polls(descriptor("foreground"))), true);
        assert!(registry.collect_all(1).is_empty());
        assert_eq!(
            registry.health()[0].availability,
            Availability::TemporarilyUnavailable
        );
        assert_eq!(registry.health()[0].last_success_at_ms, None);

        let absence = registry.collect_all(2);
        assert_eq!(absence[0].payload, json!({"app": null}));
        assert_eq!(registry.health()[0].availability, Availability::Observed);

        assert!(registry.collect_all(3).is_empty());
        let health = &registry.health()[0];
        assert_eq!(health.availability, Availability::TemporarilyUnavailable);
        assert_eq!(health.last_success_at_ms, Some(2));
        assert_eq!(health.last_error, None);

        assert_eq!(
            registry.collect_all(4)[0].availability,
            Availability::Unavailable
        );
        assert_eq!(registry.health()[0].availability, Availability::Unavailable);
        assert_eq!(registry.health()[0].last_success_at_ms, Some(2));
    }

    #[test]
    fn disabled_sensor_is_not_collected_and_failure_is_isolated() {
        let mut registry = SensorRegistry::new();
        registry.register(
            Box::new(FakeSensor {
                descriptor: descriptor("sensor.ok"),
                should_fail: false,
            }),
            true,
        );
        registry.register(
            Box::new(FakeSensor {
                descriptor: descriptor("sensor.bad"),
                should_fail: true,
            }),
            true,
        );
        registry.register(
            Box::new(FakeSensor {
                descriptor: descriptor("sensor.off"),
                should_fail: false,
            }),
            false,
        );

        let facts = registry.collect_all(1_000);
        assert_eq!(facts.len(), 1);
        let health = registry.health();
        assert_eq!(health.len(), 3);
        assert!(
            health
                .iter()
                .any(|item| item.sensor_id == "sensor.bad" && item.last_error.is_some())
        );
        assert!(
            health
                .iter()
                .any(|item| item.sensor_id == "sensor.off" && !item.enabled)
        );
    }

    #[test]
    fn focus_summary_conserves_time() {
        let facts = vec![
            Fact {
                id: "1".into(),
                source: "sensor".into(),
                kind: "foreground_app".into(),
                observed_at_ms: 0,
                valid_until_ms: None,
                privacy: PrivacyLevel::Internal,
                availability: Availability::Observed,
                dedupe_key: None,
                payload: json!({"app": "Code.exe"}),
            },
            Fact {
                id: "2".into(),
                source: "sensor".into(),
                kind: "foreground_app".into(),
                observed_at_ms: 400,
                valid_until_ms: None,
                privacy: PrivacyLevel::Internal,
                availability: Availability::Observed,
                dedupe_key: None,
                payload: json!({"app": "Browser.exe"}),
            },
            Fact {
                id: "3".into(),
                source: "sensor".into(),
                kind: "foreground_app".into(),
                observed_at_ms: 700,
                valid_until_ms: None,
                privacy: PrivacyLevel::Internal,
                availability: Availability::TemporarilyUnavailable,
                dedupe_key: None,
                payload: json!({}),
            },
        ];
        let summary = summarize_focus(&facts, 0, 1_000);
        assert_eq!(summary.attributed_ms_by_app["Code.exe"], 400);
        assert_eq!(summary.attributed_ms_by_app["Browser.exe"], 300);
        assert_eq!(summary.unattributed_ms, 300);
        assert_eq!(summary.switch_count, 1);
    }
}
