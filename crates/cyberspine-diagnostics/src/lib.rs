//! Pure formatter for facts supplied by the resident agent. No sensing or I/O.
//! Missing keys mean unknown. Only supply aggregate counts and release versions,
//! never identifiers, encoded content, or per-user fingerprints.
//!
//! Format 1 uses ASCII key=value lines with LF endings and no escaping.
//! The header versions the document independently of the config schema.
//! Keys sort by byte order. The final omitted count excludes the header and
//! footer. A consumer must treat a missing field as unknown even at zero loss.
//!
//! ```
//! use cyberspine_diagnostics::{Component, Diagnostics, Fact, Health};
//! let mut report = Diagnostics::default();
//! report.insert(Fact::Health(Component::Store, Health::Unavailable)).unwrap();
//! assert_eq!(report.export().unwrap(),
//!     "diagnostics=1\nhealth.store=unavailable\nomitted=0\n");
//! ```
//!
//! ```compile_fail
//! use cyberspine_diagnostics::Diagnostics;
//! Diagnostics::default().insert("password=CANARY");
//! ```
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, btree_map::Entry};

pub const MAX_BYTES: usize = 8192;
const HEADER: &str = "diagnostics=1\n";
const FOOTER_RESERVE: usize = "omitted=".len() + 20 + 1;

// Wire names are independent of Rust Debug and shared with the final allowlist.
macro_rules! vocabulary {
    ($name:ident { $($variant:ident => $token:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }

        impl $name {
            fn token(self) -> &'static str {
                match self { $(Self::$variant => $token),+ }
            }

            fn accepts(value: &str) -> bool {
                matches!(value, $($token)|+)
            }

            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$variant),+];
        }
    };
}

vocabulary!(Component {
    Acp => "acp", Actions => "actions", Agent => "agent", App => "app",
    Cognition => "cognition", Context => "context", Core => "core",
    Diagnostics => "diagnostics", Disclosure => "disclosure", Executor => "executor",
    Ipc => "ipc", LocalModel => "localmodel", Mcp => "mcp", Memory => "memory",
    Policy => "policy", Resident => "resident", Scheduler => "scheduler",
    Sensing => "sensing", SensingWin => "sensing_win", Store => "store",
    TopBrain => "topbrain", Ui => "ui",
});
vocabulary!(Platform {
    WindowsX64 => "windows_x64", WindowsArm64 => "windows_arm64",
    WindowsOther => "windows_other", Other => "other",
});
vocabulary!(Health {
    Healthy => "healthy", Degraded => "degraded", Disabled => "disabled",
    TemporarilyUnavailable => "temporarily_unavailable", Unavailable => "unavailable",
});
vocabulary!(Counter {
    Attempts => "attempts", Successes => "successes", Failures => "failures",
    Retries => "retries", Dropped => "dropped",
});
vocabulary!(ErrorKind {
    Timeout => "timeout", PermissionDenied => "permission_denied",
    InvalidData => "invalid_data", Unsupported => "unsupported",
    ResourceExhausted => "resource_exhausted", Io => "io", Other => "other",
});
vocabulary!(PrivacyControl {
    Sensing => "sensing", LocalOnly => "local_only", Redaction => "redaction",
    RetentionLimit => "retention_limit",
});
vocabulary!(Setting { Enabled => "enabled", Disabled => "disabled", Unknown => "unknown" });

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fact {
    Version(Component, u16, u16, u16),
    Platform(Platform),
    Health(Component, Health),
    Count(Component, Counter, u64),
    LastError(Component, ErrorKind),
    ConfigSchema(u32),
    Privacy(PrivacyControl, Setting),
}

impl Fact {
    fn fields(self) -> (String, String) {
        match self {
            Self::Version(c, major, minor, patch) => (
                format!("version.{}", c.token()),
                format!("{major}.{minor}.{patch}"),
            ),
            Self::Platform(p) => ("platform".into(), p.token().into()),
            Self::Health(c, h) => (format!("health.{}", c.token()), h.token().into()),
            Self::Count(c, k, n) => (format!("count.{}.{}", c.token(), k.token()), n.to_string()),
            Self::LastError(c, e) => (format!("last_error.{}", c.token()), e.token().into()),
            Self::ConfigSchema(n) => ("config_schema".into(), n.to_string()),
            Self::Privacy(p, s) => (format!("privacy.{}", p.token()), s.token().into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    DuplicateKey,
    BudgetTooSmall,
    SelfCheckFailed,
}

/// One entry per closed-schema key. Repeated observations cannot grow the map.
#[derive(Default)]
pub struct Diagnostics {
    fields: BTreeMap<String, String>,
}

impl Diagnostics {
    /// A duplicate (even an identical fact) leaves the original value intact.
    pub fn insert(&mut self, fact: Fact) -> Result<(), Error> {
        let (key, value) = fact.fields();
        match self.fields.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(value);
                Ok(())
            }
            Entry::Occupied(_) => Err(Error::DuplicateKey),
        }
    }

    pub fn export(&self) -> Result<String, Error> {
        self.export_with_limit(MAX_BYTES)
    }

    /// Keep a lexicographic prefix of whole records, reserving space for a
    /// worst-case omitted count. The final line always gives the exact loss.
    pub fn export_with_limit(&self, limit: usize) -> Result<String, Error> {
        let limit = limit.min(MAX_BYTES);
        if limit < HEADER.len() + FOOTER_RESERVE {
            return Err(Error::BudgetTooSmall);
        }
        let mut doc = String::from(HEADER);
        let mut omitted = self.fields.len();
        for (key, value) in &self.fields {
            if doc.len() + key.len() + value.len() + 2 > limit - FOOTER_RESERVE {
                break;
            }
            doc.push_str(key);
            doc.push('=');
            doc.push_str(value);
            doc.push('\n');
            omitted -= 1;
        }
        doc.push_str(&format!("omitted={omitted}\n"));
        if doc.len() > limit || !self_check(&doc, self.fields.len()) {
            return Err(Error::SelfCheckFailed);
        }
        Ok(doc)
    }
}

fn decimal<T: std::str::FromStr + ToString>(value: &str) -> bool {
    value.parse::<T>().is_ok_and(|n| n.to_string() == value)
}

fn valid_record(key: &str, value: &str) -> bool {
    let mut parts = key.split('.');
    let kind = parts.next();
    let subject = parts.next();
    let metric = parts.next();
    if parts.next().is_some() {
        return false;
    }
    match (kind, subject, metric) {
        (Some("config_schema"), None, None) => decimal::<u32>(value),
        (Some("platform"), None, None) => Platform::accepts(value),
        (Some("privacy"), Some(p), None) => PrivacyControl::accepts(p) && Setting::accepts(value),
        (Some("count"), Some(c), Some(k)) => {
            Component::accepts(c) && Counter::accepts(k) && decimal::<u64>(value)
        }
        (Some(kind), Some(c), None) if Component::accepts(c) => match kind {
            "health" => Health::accepts(value),
            "last_error" => ErrorKind::accepts(value),
            "version" => value.split('.').count() == 3 && value.split('.').all(decimal::<u16>),
            _ => false,
        },
        _ => false,
    }
}

// Reparse the finished bytes. Reject path, address, whitespace and control
// delimiters, then reject even token-shaped payloads outside the exact grammar.
fn self_check(doc: &str, expected: usize) -> bool {
    let allowed = |b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'=' | b'\n');
    if doc.len() > MAX_BYTES || !doc.bytes().all(allowed) {
        return false;
    }
    let Some(body) = doc.strip_prefix(HEADER).and_then(|s| s.strip_suffix('\n')) else {
        return false;
    };
    let mut lines = body.split('\n');
    let Some(omitted) = lines.next_back().and_then(|s| s.strip_prefix("omitted=")) else {
        return false;
    };
    let mut previous = None;
    let mut remaining = expected;
    for line in lines {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        if remaining == 0
            || key.len() > 64
            || value.len() > 32
            || previous.is_some_and(|last| last >= key)
            || !valid_record(key, value)
        {
            return false;
        }
        previous = Some(key);
        remaining -= 1;
    }
    omitted == remaining.to_string()
}

#[cfg(test)]
mod tests;
