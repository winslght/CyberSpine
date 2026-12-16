//! Platform-neutral signals between the resident and its registered adapters.
use serde::{Deserialize, Serialize};

pub const PROTOCOL: u8 = 1;

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_lowercase()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Normal,
    Urgent,
    Control,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    Perception { available: bool },
    ReflexUnavailable,
    SetEnabled { enabled: bool },
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub protocol: u8,
    pub plugin_id: String,
    pub generation: u64,
    pub sequence: u64,
    pub priority: Priority,
    pub unix_ms: i64,
    pub body: Body,
}

impl Signal {
    pub fn valid(&self) -> bool {
        self.protocol == PROTOCOL
            && valid_id(&self.plugin_id)
            && self.generation != 0
            && self.sequence != 0
            && self.unix_ms >= 0
            && matches!(
                (self.priority, self.body),
                (Priority::Normal, Body::Perception { .. })
                    | (Priority::Urgent, Body::ReflexUnavailable)
                    | (Priority::Control, Body::SetEnabled { .. })
            )
    }
}
