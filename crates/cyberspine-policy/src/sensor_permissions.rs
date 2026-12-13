//! Policy declarations and active opt-ins for sensor cells.

use cyberspine_core::{PrivacyLevel, TimestampMs};
use std::collections::BTreeMap;

pub const SESSION_SENSOR_ID: &str = "win.session";
pub const IDLE_SENSOR_ID: &str = "win.idle";

#[derive(Debug, PartialEq, Eq)]
pub struct SensorDeclaration {
    pub id: &'static str,
    pub privacy_tier: PrivacyLevel,
    /// The complete facts-only payload declaration for this sensor.
    pub fact_fields: &'static [&'static str],
}

impl SensorDeclaration {
    pub const fn enabled_by_default(&self) -> bool {
        false
    }
}

const DECLARATIONS: &[SensorDeclaration] = &[
    SensorDeclaration {
        id: SESSION_SENSOR_ID,
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["state"],
    },
    SensorDeclaration {
        id: "win.session_lock",
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["locked"],
    },
    SensorDeclaration {
        id: IDLE_SENSOR_ID,
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["bucket"],
    },
    SensorDeclaration {
        id: "win.foreground_app",
        privacy_tier: PrivacyLevel::Sensitive,
        fact_fields: &["app"], // Executable basename.
    },
    SensorDeclaration {
        id: "win.power",
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["ac_online", "battery_present", "battery_percent"],
    },
    SensorDeclaration {
        id: "win.wifi",
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["wifi_connected"],
    },
    SensorDeclaration {
        id: "win.cpu_load",
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["cpu_percent"],
    },
    SensorDeclaration {
        id: "win.memory_load",
        privacy_tier: PrivacyLevel::Internal,
        fact_fields: &["memory_percent"],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownSensor;

impl std::fmt::Display for UnknownSensor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("unknown sensor")
    }
}

impl std::error::Error for UnknownSensor {}

/// A sensor-scoped opt-in created by the trusted caller after user confirmation.
/// Enabling consumes the record. Revocation discards the active record.
#[derive(Debug, PartialEq, Eq)]
pub struct SensorOptIn {
    declaration: &'static SensorDeclaration,
    confirmed_at_ms: TimestampMs,
}

impl SensorOptIn {
    pub fn record_explicit(
        sensor_id: &str,
        confirmed_at_ms: TimestampMs,
    ) -> Result<Self, UnknownSensor> {
        Ok(Self {
            declaration: SensorPermissionRegistry::declaration(sensor_id)?,
            confirmed_at_ms,
        })
    }

    pub fn sensor_id(&self) -> &'static str {
        self.declaration.id
    }

    pub fn confirmed_at_ms(&self) -> TimestampMs {
        self.confirmed_at_ms
    }
}

/// In-memory permissions for one owner. Callers consult the current state at
/// the collection boundary. Settings snapshots carry no registry opt-in records.
#[derive(Debug, Default)]
pub struct SensorPermissionRegistry {
    active: BTreeMap<&'static str, SensorOptIn>,
}

impl SensorPermissionRegistry {
    pub fn declarations() -> &'static [SensorDeclaration] {
        DECLARATIONS
    }

    pub fn declaration(sensor_id: &str) -> Result<&'static SensorDeclaration, UnknownSensor> {
        DECLARATIONS
            .iter()
            .find(|declaration| declaration.id == sensor_id)
            .ok_or(UnknownSensor)
    }

    /// Apply the registered privacy floor to a caller-provided fact label.
    pub fn effective_privacy(
        sensor_id: &str,
        reported: PrivacyLevel,
    ) -> Result<PrivacyLevel, UnknownSensor> {
        Ok(Self::declaration(sensor_id)?.privacy_tier.max(reported))
    }

    pub fn active_opt_in(&self, sensor_id: &str) -> Result<Option<&SensorOptIn>, UnknownSensor> {
        let declaration = Self::declaration(sensor_id)?;
        Ok(self.active.get(declaration.id))
    }

    /// Unknown IDs are denied even when other sensors have opted in.
    pub fn is_enabled(&self, sensor_id: &str) -> bool {
        matches!(self.active_opt_in(sensor_id), Ok(Some(_)))
    }

    /// Run the coarse session poll only with an active opt-in for `win.session`.
    /// `None` means permission was absent. The poll supplies its own result.
    pub fn poll_session<T>(&self, poll: impl FnOnce() -> T) -> Option<T> {
        self.is_enabled(SESSION_SENSOR_ID).then(poll)
    }

    /// Run the coarse idle poll only with an active opt-in for `win.idle`.
    /// `None` means permission was absent. The poll supplies its own result.
    pub fn poll_idle<T>(&self, poll: impl FnOnce() -> T) -> Option<T> {
        self.is_enabled(IDLE_SENSOR_ID).then(poll)
    }

    pub fn enable(&mut self, opt_in: SensorOptIn) {
        self.active.insert(opt_in.sensor_id(), opt_in);
    }

    /// Remove permission synchronously. Repeated calls for a known ID succeed.
    pub fn disable(&mut self, sensor_id: &str) -> Result<(), UnknownSensor> {
        let declaration = Self::declaration(sensor_id)?;
        self.active.remove(declaration.id);
        Ok(())
    }
}
