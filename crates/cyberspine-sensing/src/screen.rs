//! Bounded screen observations shared by the Windows adapter and local status view.

use cyberspine_core::{Availability, Fact, PrivacyLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const SCREEN_SOURCE: &str = "win.screen_uia";
pub const SCREEN_KIND: &str = "screen_summary";
pub const MAX_NODES: usize = 96;
pub const MAX_FRAGMENTS: usize = 6;
const APP_CHARS: usize = 80;
const TITLE_CHARS: usize = 120;
const FRAGMENT_CHARS: usize = 64;
const MIN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Text,
    Button,
    Link,
    Edit,
    List,
    ListItem,
    Tree,
    TreeItem,
    MenuItem,
    Tab,
    CheckBox,
    RadioButton,
    Image,
    Other,
}

impl ControlKind {
    pub fn allows_fragment(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Button | Self::Link | Self::MenuItem | Self::Tab
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "文本",
            Self::Button => "按钮",
            Self::Link => "链接",
            Self::Edit => "输入框",
            Self::List => "列表",
            Self::ListItem => "列表项",
            Self::Tree => "树",
            Self::TreeItem => "树节点",
            Self::MenuItem => "菜单项",
            Self::Tab => "标签页",
            Self::CheckBox => "复选框",
            Self::RadioButton => "单选按钮",
            Self::Image => "图片",
            Self::Other => "其他",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenSummary {
    pub application: Option<String>,
    pub title: Option<String>,
    pub controls: BTreeMap<ControlKind, u8>,
    pub fragments: Vec<String>,
    pub partial: bool,
}

impl std::fmt::Debug for ScreenSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenSummary")
            .field("controls", &self.controls)
            .field("fragment_count", &self.fragments.len())
            .field("partial", &self.partial)
            .finish_non_exhaustive()
    }
}

impl ScreenSummary {
    pub fn start(application: Option<&str>, title: impl Iterator<Item = char>) -> Self {
        Self {
            application: application.and_then(|app| fold(app.chars(), APP_CHARS)),
            title: fold(title, TITLE_CHARS),
            controls: BTreeMap::new(),
            fragments: Vec::new(),
            partial: false,
        }
    }

    pub fn add_control(&mut self, kind: ControlKind) {
        if self.control_count() < MAX_NODES {
            *self.controls.entry(kind).or_default() += 1;
        }
    }

    pub fn control_count(&self) -> usize {
        self.controls
            .values()
            .map(|&count| usize::from(count))
            .sum()
    }

    pub fn wants_fragment(&self, kind: ControlKind) -> bool {
        kind.allows_fragment() && self.fragments.len() < MAX_FRAGMENTS
    }

    pub fn add_fragment(&mut self, kind: ControlKind, text: impl Iterator<Item = char>) {
        if self.wants_fragment(kind)
            && let Some(fragment) = fold(text, FRAGMENT_CHARS)
            && self.title.as_ref() != Some(&fragment)
            && !self.fragments.contains(&fragment)
        {
            self.fragments.push(fragment);
        }
    }

    pub fn is_bounded(&self) -> bool {
        self.control_count() <= MAX_NODES
            && self.fragments.len() <= MAX_FRAGMENTS
            && self
                .application
                .as_ref()
                .is_none_or(|app| line_is_bounded(app, APP_CHARS))
            && self
                .title
                .as_ref()
                .is_none_or(|title| line_is_bounded(title, TITLE_CHARS))
            && self
                .fragments
                .iter()
                .all(|fragment| line_is_bounded(fragment, FRAGMENT_CHARS))
    }
}

fn line_is_bounded(line: &str, limit: usize) -> bool {
    fold(line.chars(), limit).as_deref() == Some(line)
}

fn fold(text: impl Iterator<Item = char>, limit: usize) -> Option<String> {
    let mut line = String::new();
    let mut space = false;
    let mut remaining = limit;
    // Providers can return very large names, including long runs of whitespace.
    for c in text.take(limit * 4) {
        if c.is_whitespace()
            || c.is_control()
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            space = !line.is_empty();
            continue;
        }
        if remaining <= usize::from(space) {
            break;
        }
        if space {
            line.push(' ');
            space = false;
            remaining -= 1;
        }
        line.push(c);
        remaining -= 1;
    }
    (!line.is_empty()).then_some(line)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenReason {
    SessionLocked,
    SessionUnknown,
    ResidentPaused,
    ResidentUnavailable,
    NoForeground,
    UiaUnavailable,
    WindowUnreadable,
    EventHookUnavailable,
    WorkerUnavailable,
    LedgerUnavailable,
}

impl ScreenReason {
    pub const fn availability(self) -> Availability {
        match self {
            Self::UiaUnavailable
            | Self::WorkerUnavailable
            | Self::LedgerUnavailable
            | Self::ResidentUnavailable => Availability::Unavailable,
            _ => Availability::TemporarilyUnavailable,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::SessionLocked => "session_locked",
            Self::SessionUnknown => "session_unknown",
            Self::ResidentPaused => "resident_paused",
            Self::ResidentUnavailable => "resident_unavailable",
            Self::NoForeground => "no_foreground",
            Self::UiaUnavailable => "uia_unavailable",
            Self::WindowUnreadable => "window_unreadable",
            Self::EventHookUnavailable => "event_hook_unavailable",
            Self::WorkerUnavailable => "worker_unavailable",
            Self::LedgerUnavailable => "ledger_unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScreenStatus {
    Disabled,
    Waiting,
    Observed {
        summary: ScreenSummary,
        at_ms: TimestampMs,
    },
    Unavailable {
        reason: ScreenReason,
    },
}

impl ScreenStatus {
    /// Only collection results use the facts ledger. Configuration and admission
    /// states are reported in the status view.
    pub fn fact(&self, now_ms: TimestampMs) -> Option<Fact> {
        let (availability, payload) = match self {
            Self::Observed { summary, .. } if summary.is_bounded() => {
                (Availability::Observed, serde_json::to_value(summary).ok()?)
            }
            Self::Unavailable { reason } => {
                (reason.availability(), serde_json::json!({"reason":reason}))
            }
            _ => return None,
        };
        Some(Fact {
            id: format!("{SCREEN_SOURCE}-{now_ms}"),
            source: SCREEN_SOURCE.into(),
            kind: SCREEN_KIND.into(),
            observed_at_ms: now_ms,
            valid_until_ms: now_ms.checked_add(60 * 60 * 1_000),
            privacy: PrivacyLevel::Sensitive,
            availability,
            dedupe_key: None,
            payload,
        })
    }

    pub fn same_reading(&self, previous: &Self) -> bool {
        match (self, previous) {
            (Self::Observed { summary: left, .. }, Self::Observed { summary: right, .. }) => {
                left == right
            }
            _ => self == previous,
        }
    }
}

/// Retain one pending event during a burst, including its trailing edge.
#[derive(Default)]
pub struct ScreenThrottle {
    pending: bool,
    last_started: Option<Instant>,
}

impl ScreenThrottle {
    pub fn notify(&mut self) {
        self.pending = true;
    }

    /// A worker may start later than the request timestamp used by `ready`.
    pub fn record_start(&mut self, started: Instant) {
        self.last_started = Some(started);
    }

    pub fn ready(&mut self, now: Instant) -> bool {
        if self.pending
            && self
                .last_started
                .is_none_or(|last| now.saturating_duration_since(last) >= MIN_INTERVAL)
        {
            self.pending = false;
            self.last_started = Some(now);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_folds_visible_labels() {
        let mut summary = ScreenSummary::start(Some(" Demo.exe "), " \nDemo\ttitle ".chars());
        assert_eq!(summary.title.as_deref(), Some("Demo title"));
        for _ in 0..(MAX_NODES + 5) {
            summary.add_control(ControlKind::Text);
        }
        summary.add_fragment(ControlKind::Edit, "value".chars());
        summary.add_fragment(ControlKind::Text, "Demo title".chars());
        summary.add_fragment(ControlKind::Text, "one\n two".chars());
        summary.add_fragment(ControlKind::Button, "one two".chars());
        for i in 0..MAX_FRAGMENTS {
            summary.add_fragment(
                ControlKind::Text,
                format!("{i}{}", "你".repeat(200)).chars(),
            );
        }
        assert_eq!(summary.control_count(), MAX_NODES);
        assert_eq!(summary.fragments.len(), MAX_FRAGMENTS);
        assert_eq!(summary.fragments[0], "one two");
        assert_eq!(summary.fragments[1].chars().count(), FRAGMENT_CHARS);
        assert!(summary.is_bounded());
        let fact = ScreenStatus::Observed { summary, at_ms: 1 }
            .fact(1)
            .unwrap();
        assert_eq!(fact.availability, Availability::Observed);
        assert_eq!(fact.privacy, PrivacyLevel::Sensitive);
        assert!(!fact.privacy.may_enter_context(PrivacyLevel::Restricted));
        assert_eq!(fact.payload["fragments"][0], "one two");
    }

    #[test]
    fn coalesces_content_events_and_never_scans_again_on_silence() {
        let now = Instant::now();
        let mut throttle = ScreenThrottle::default();
        assert!(!throttle.ready(now));
        throttle.notify();
        assert!(throttle.ready(now));
        for _ in 0..10 {
            throttle.notify();
            assert!(!throttle.ready(now + MIN_INTERVAL / 2));
        }
        assert!(throttle.ready(now + MIN_INTERVAL));
        let worker_start = now + MIN_INTERVAL + Duration::from_millis(100);
        throttle.record_start(worker_start);
        throttle.notify();
        assert!(!throttle.ready(now + 2 * MIN_INTERVAL));
        assert!(throttle.ready(worker_start + MIN_INTERVAL));
        assert!(!throttle.ready(now + 3 * MIN_INTERVAL));
    }
}
