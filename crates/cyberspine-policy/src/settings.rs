//! Complete snapshots, never patches. One ASCII key=value per line (LF or
//! CRLF), no comments, whitespace or aliases. Order is irrelevant on input.
//! Fixed scalar fields need only std and allow rejecting duplicate keys before
//! decoding values. Errors never echo untrusted keys or values.
//!
//! V0 has only session_lock, idle_time and the two integration flags. Migration
//! disables all new sources and uses the same budgets and quiet hours as a
//! fresh install. Consent comes exclusively from the caller for one transition.

mod summary;
pub use summary::SettingsSummary;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// V1 retains UTC endpoints on import and re-export. V2 and V3 use local time.
pub const SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietBasis {
    LegacyUtc,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sensor {
    SessionLock,
    IdleTime,
    ForegroundApp,
    Power,
    CpuLoad,
    MemoryLoad,
}

// Never-collect data has no representation, even with explicit consent.
const SOURCES: &[(Sensor, &str)] = &[
    (Sensor::SessionLock, "session_lock"),
    (Sensor::IdleTime, "idle_time"),
    (Sensor::ForegroundApp, "foreground_app"),
    (Sensor::Power, "power"),
    (Sensor::CpuLoad, "cpu_load"),
    (Sensor::MemoryLoad, "memory_load"),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Consent {
    #[default]
    Absent,
    Explicit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsError {
    Malformed,
    DuplicateKey,
    UnknownField,
    Missing(&'static str),
    UnsupportedVersion(u32),
    InvalidBoolean(&'static str),
    OutOfRange(&'static str),
    EqualQuietEndpoints,
    QuietBasisRequiresConsent,
    CollectionRequiresConsent(Sensor),
    TopBrainRequiresConsent,
    LimbsRequireConsent,
    UnlockSuggestionRequiresConsent,
}

/// Daily half-open interval in minutes since midnight in the specified time basis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    pub basis: QuietBasis,
    pub start_minute: u32,
    pub end_minute: u32,
}

impl QuietHours {
    pub fn contains(&self, minute: u32) -> bool {
        if minute >= 1440 {
            return false;
        }
        if self.start_minute < self.end_minute {
            (self.start_minute..self.end_minute).contains(&minute)
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

/// Zero inferences disables local inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalModelBudget {
    pub inferences_per_minute: u32,
    pub generated_tokens_per_call: u32,
    pub timeout_ms: u32,
}

/// Policy values come from defaults, validated imports and narrow typed updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    collection: BTreeSet<Sensor>,
    quiet: QuietHours,
    budget: LocalModelBudget,
    top_brain: bool,
    limbs: bool,
    unlock_suggestion: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            collection: BTreeSet::new(),
            quiet: QuietHours {
                basis: QuietBasis::Local,
                start_minute: 1320,
                end_minute: 420,
            },
            budget: LocalModelBudget {
                inferences_per_minute: 0,
                generated_tokens_per_call: 64,
                timeout_ms: 2000,
            },
            top_brain: false,
            limbs: false,
            unlock_suggestion: false,
        }
    }
}

impl Settings {
    /// Emergency shutdown must never change time basis or raise a budget.
    pub fn revoked(&self) -> Self {
        let mut next = self.clone();
        next.collection.clear();
        next.top_brain = false;
        next.limbs = false;
        next.unlock_suggestion = false;
        next.budget.inferences_per_minute = 0;
        next
    }

    pub fn schema_version(&self) -> u32 {
        match self.quiet.basis {
            QuietBasis::LegacyUtc => 1,
            QuietBasis::Local => SCHEMA_VERSION,
        }
    }
    pub fn collects(&self, sensor: Sensor) -> bool {
        self.collection.contains(&sensor)
    }
    pub fn quiet_hours(&self) -> QuietHours {
        self.quiet
    }
    pub fn local_model(&self) -> LocalModelBudget {
        self.budget
    }
    pub fn top_brain_enabled(&self) -> bool {
        self.top_brain
    }
    pub fn limbs_enabled(&self) -> bool {
        self.limbs
    }

    pub fn unlock_suggestion_enabled(&self) -> bool {
        self.unlock_suggestion
    }

    /// The current desktop setting uses local quiet hours. Legacy UTC
    /// snapshots retain their original schema and cannot carry this grant.
    pub fn with_unlock_suggestion(&self, enabled: bool) -> Option<Self> {
        if enabled && self.quiet.basis == QuietBasis::LegacyUtc {
            return None;
        }
        let mut next = self.clone();
        next.unlock_suggestion = enabled;
        Some(next)
    }

    /// Read a complete on-disk v2 or v3 snapshot. Only v2 requires rewriting.
    pub fn read_desktop_file(input: &str) -> Result<(Self, bool), SettingsError> {
        let (settings, version) = Self::decode(input)?;
        if !matches!(version, 2 | SCHEMA_VERSION) {
            return Err(SettingsError::UnsupportedVersion(version));
        }
        Ok((settings, version == 2))
    }

    /// Compare the final migrated snapshot against the trusted current state.
    /// Use the default as baseline when there is no trusted previous state.
    pub fn import(&self, input: &str, consent: Consent) -> Result<Self, SettingsError> {
        let (next, _) = Self::decode(input)?;
        if consent == Consent::Absent {
            if let Some(&sensor) = next.collection.difference(&self.collection).next() {
                return Err(SettingsError::CollectionRequiresConsent(sensor));
            }
            if next.top_brain && !self.top_brain {
                return Err(SettingsError::TopBrainRequiresConsent);
            }
            // No proper daily window in one basis guarantees coverage of
            // another across all possible future offsets, even at UTC+0 now.
            if self.quiet.basis != next.quiet.basis {
                return Err(SettingsError::QuietBasisRequiresConsent);
            }
            if next.limbs && !self.limbs {
                return Err(SettingsError::LimbsRequireConsent);
            }
            if next.unlock_suggestion && !self.unlock_suggestion {
                return Err(SettingsError::UnlockSuggestionRequiresConsent);
            }
        }
        Ok(next)
    }

    fn decode(input: &str) -> Result<(Self, u32), SettingsError> {
        let mut fields = Fields::parse(input)?;
        let version = fields.number("schema_version", 0, u32::MAX)?;
        if !matches!(version, 0 | 1 | 2 | SCHEMA_VERSION) {
            return Err(SettingsError::UnsupportedVersion(version));
        }
        let mut next = Self::default();
        for &(sensor, key) in SOURCES {
            if version == 0 && !matches!(sensor, Sensor::SessionLock | Sensor::IdleTime) {
                continue;
            }
            if fields.boolean(key)? {
                next.collection.insert(sensor);
            }
        }
        next.top_brain = fields.boolean("top_brain")?;
        next.limbs = fields.boolean("limbs")?;
        if version != 0 {
            next.quiet = QuietHours {
                basis: if version == 1 {
                    QuietBasis::LegacyUtc
                } else {
                    QuietBasis::Local
                },
                start_minute: fields.number("quiet_start_minute", 0, 1439)?,
                end_minute: fields.number("quiet_end_minute", 0, 1439)?,
            };
            if next.quiet.start_minute == next.quiet.end_minute {
                return Err(SettingsError::EqualQuietEndpoints);
            }
            next.budget = LocalModelBudget {
                inferences_per_minute: fields.number("inferences_per_minute", 0, 6)?,
                generated_tokens_per_call: fields.number("generated_tokens_per_call", 1, 64)?,
                timeout_ms: fields.number("timeout_ms", 1, 5000)?,
            };
        }
        if version == SCHEMA_VERSION {
            next.unlock_suggestion = fields.boolean("unlock_suggestion")?;
        }
        if !fields.0.is_empty() {
            return Err(SettingsError::UnknownField);
        }
        Ok((next, version))
    }

    /// Canonical snapshot, with a final LF. No persisted consent.
    pub fn export(&self) -> String {
        let mut out = format!("schema_version={}\n", self.schema_version());
        for &(sensor, key) in SOURCES {
            writeln!(out, "{key}={}", self.collects(sensor)).unwrap();
        }
        writeln!(out, "top_brain={}", self.top_brain).unwrap();
        writeln!(out, "limbs={}", self.limbs).unwrap();
        writeln!(out, "quiet_start_minute={}", self.quiet.start_minute).unwrap();
        writeln!(out, "quiet_end_minute={}", self.quiet.end_minute).unwrap();
        writeln!(
            out,
            "inferences_per_minute={}",
            self.budget.inferences_per_minute
        )
        .unwrap();
        writeln!(
            out,
            "generated_tokens_per_call={}",
            self.budget.generated_tokens_per_call
        )
        .unwrap();
        writeln!(out, "timeout_ms={}", self.budget.timeout_ms).unwrap();
        if self.schema_version() == SCHEMA_VERSION {
            writeln!(out, "unlock_suggestion={}", self.unlock_suggestion).unwrap();
        }
        out
    }
}

struct Fields<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Fields<'a> {
    fn parse(input: &'a str) -> Result<Self, SettingsError> {
        if input.len() > 4096 {
            return Err(SettingsError::Malformed);
        }
        let mut fields = BTreeMap::new();
        for line in input.lines() {
            let (key, value) = line.split_once('=').ok_or(SettingsError::Malformed)?;
            if fields.insert(key, value).is_some() {
                return Err(SettingsError::DuplicateKey);
            }
        }
        Ok(Self(fields))
    }

    fn take(&mut self, key: &'static str) -> Result<&'a str, SettingsError> {
        self.0.remove(key).ok_or(SettingsError::Missing(key))
    }

    fn boolean(&mut self, key: &'static str) -> Result<bool, SettingsError> {
        self.take(key)?
            .parse()
            .map_err(|_| SettingsError::InvalidBoolean(key))
    }

    fn number(&mut self, key: &'static str, min: u32, max: u32) -> Result<u32, SettingsError> {
        let raw = self.take(key)?;
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SettingsError::OutOfRange(key));
        }
        raw.parse()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or(SettingsError::OutOfRange(key))
    }
}
