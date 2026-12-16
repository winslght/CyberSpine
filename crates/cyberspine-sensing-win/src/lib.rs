//! Poll-only sensors for the resident agent. No collection until enabled.
use cyberspine_core::{Availability, Fact, PrivacyLevel, TimestampMs};
pub use cyberspine_sensing::desktop::{IdleBucket, SessionLock, poll_idle, poll_session_lock};
use cyberspine_sensing::{Sensor, SensorDescriptor, SensorHealth, SensorRegistry};
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[cfg(windows)]
pub mod screen;
#[cfg(any(windows, test))]
mod screen_exclusion;

mod connectivity_power;
pub use connectivity_power::{
    BatteryLevelBucket, ConnectivityPowerSnapshot, PowerSource, poll_connectivity_power,
    poll_power, poll_wifi_connected,
};
mod wifi;
pub use wifi::{WifiConnectivity, WifiUnknownReason, poll_wifi_connectivity};

#[cfg(any(windows, test))]
mod normalize;
#[cfg(any(windows, test))]
mod windows;

// Check the adapter and its bindings without calling or linking Win32 on Linux.
#[cfg(test)]
const _: fn(Kind, &Session, TimestampMs) -> Option<Value> = windows::sample;

const NEVER: &[&str] = &[
    "window_title",
    "typed_content",
    "keystrokes",
    "clipboard_contents",
    "mouse_coordinates",
    "screen_pixels",
    "notification_bodies",
    "credentials",
    "raw_private_communications",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Lock,
    Foreground,
    Idle,
    Power,
    Cpu,
    Memory,
}

impl Kind {
    fn descriptor(self) -> SensorDescriptor {
        let (kind, name, fields): (_, _, &[&str]) = match self {
            Self::Lock => ("session_lock", "Session lock", &["locked"]),
            Self::Foreground => ("foreground_app", "Foreground application", &["app"]),
            Self::Idle => ("idle", "Session idle time", &["bucket"]),
            Self::Power => (
                "power",
                "Power supply",
                &["ac_online", "battery_present", "battery_percent"],
            ),
            Self::Cpu => ("cpu_load", "CPU load", &["cpu_percent"]),
            Self::Memory => ("memory_load", "Physical memory load", &["memory_percent"]),
        };
        SensorDescriptor {
            id: format!("win.{kind}"),
            display_name: name.into(),
            capabilities: vec![kind.into()],
            collected_fields: fields.iter().map(|s| s.to_string()).collect(),
            never_collected_fields: NEVER.iter().map(|s| s.to_string()).collect(),
            privacy: if self == Self::Foreground {
                PrivacyLevel::Sensitive
            } else {
                PrivacyLevel::Internal
            },
            event_driven: false,
        }
    }
}

#[derive(Default)]
struct Session {
    unlocked: AtomicBool,
    // Poll time and cumulative idle, kernel and user times.
    baseline: Mutex<Option<(TimestampMs, [u64; 3])>>,
}

impl Session {
    fn admit(&self, kind: Kind, sample: impl FnOnce() -> Option<Value>) -> Option<Value> {
        if kind == Kind::Lock {
            let result = sample();
            self.unlocked.store(
                result.as_ref().and_then(|v| v["locked"].as_bool()) == Some(false),
                Ordering::SeqCst,
            );
            result
        } else if self.unlocked.load(Ordering::SeqCst) {
            sample()
        } else {
            None
        }
    }
}

/// Own the registry so a disabled or failed lock poll can never reuse an old unlock.
pub struct WindowsSensors {
    registry: SensorRegistry,
    session: Arc<Session>,
    descriptors: Vec<SensorDescriptor>,
}

impl Default for WindowsSensors {
    fn default() -> Self {
        let mut registry = SensorRegistry::new();
        let session = Arc::new(Session::default());
        let mut descriptors = Vec::new();
        // SensorRegistry polls in registration order.
        for kind in [
            Kind::Lock,
            Kind::Foreground,
            Kind::Idle,
            Kind::Power,
            Kind::Cpu,
            Kind::Memory,
        ] {
            let descriptor = kind.descriptor();
            descriptors.push(descriptor.clone());
            registry.register(
                Box::new(Poll {
                    kind,
                    descriptor,
                    session: session.clone(),
                }),
                false,
            );
        }
        Self {
            registry,
            session,
            descriptors,
        }
    }
}

impl WindowsSensors {
    pub fn descriptors(&self) -> &[SensorDescriptor] {
        &self.descriptors
    }

    pub fn health(&self) -> Vec<SensorHealth> {
        self.registry.health()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if !enabled && matches!(id, "win.cpu_load" | "win.session_lock") {
            self.reset();
        }
        self.registry.set_enabled(id, enabled)
    }

    /// Call on suspend/resume to discard counters across the gap.
    pub fn reset(&mut self) {
        self.session.unlocked.store(false, Ordering::SeqCst);
        self.session
            .baseline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    /// Supply a distinct timestamp per batch.
    pub fn collect_all(&mut self, now_ms: TimestampMs) -> Vec<Fact> {
        self.session.unlocked.store(false, Ordering::SeqCst);
        let facts = self.registry.collect_all(now_ms);
        if !self.session.unlocked.load(Ordering::SeqCst) {
            self.session
                .baseline
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
        facts
    }
}

struct Poll {
    kind: Kind,
    descriptor: SensorDescriptor,
    session: Arc<Session>,
}

impl Sensor for Poll {
    fn descriptor(&self) -> &SensorDescriptor {
        &self.descriptor
    }

    fn collect(&mut self, now_ms: TimestampMs) -> Result<Vec<Fact>, String> {
        let payload = self.session.admit(self.kind, || {
            #[cfg(windows)]
            {
                windows::sample(self.kind, &self.session, now_ms)
            }
            #[cfg(not(windows))]
            {
                None
            }
        });
        Ok(vec![self.fact(now_ms, payload)])
    }
}

impl Poll {
    fn fact(&self, now_ms: TimestampMs, payload: Option<Value>) -> Fact {
        let d = &self.descriptor;
        Fact {
            id: format!("{}-{now_ms}", d.id),
            source: d.id.clone(),
            kind: d.capabilities[0].clone(),
            observed_at_ms: now_ms,
            valid_until_ms: now_ms.checked_add(5_000),
            privacy: d.privacy,
            availability: if payload.is_some() {
                Availability::Observed
            } else if cfg!(windows) {
                Availability::TemporarilyUnavailable
            } else {
                Availability::Unavailable
            },
            dedupe_key: None,
            payload: payload.unwrap_or_else(|| {
                if self.kind == Kind::Idle {
                    serde_json::json!({"bucket": IdleBucket::Unknown.as_str()})
                } else {
                    serde_json::json!({})
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests;
