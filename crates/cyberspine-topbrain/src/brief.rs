use cyberspine_cognition::PLAN_WINDOW_MS;
use cyberspine_core::{Availability, TimestampMs};
use cyberspine_disclosure::{TaintSet, Verdict};
use std::fmt::Write;

/// A category of observed change that can be disclosed without source identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangeKind {
    Activity,
    Availability,
    Resource,
    Schedule,
    WorkContext,
}

impl ChangeKind {
    fn label(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Availability => "availability",
            Self::Resource => "resource",
            Self::Schedule => "schedule",
            Self::WorkContext => "work_context",
        }
    }
}

/// The advisory judgment requested from the top brain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judgment {
    AssessUncertainty,
    ChooseNextStep,
    Prioritize,
}

impl Judgment {
    fn label(self) -> &'static str {
        match self {
            Self::AssessUncertainty => "assess_uncertainty",
            Self::ChooseNextStep => "choose_next_step",
            Self::Prioritize => "prioritize",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BriefError {
    MissingChanges,
    TooManyChanges,
    DuplicateChange,
    CountOutOfRange,
    InvalidLifetime,
    NotYetValid,
    Expired,
    DisclosureBlocked,
}

/// A time-limited request containing coarse change counts and context availability.
/// The caller supplies the relevant context and a deadline within the planning window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscalationBrief {
    changes: Vec<(ChangeKind, u8)>,
    context: Availability,
    judgment: Judgment,
    created_at_ms: TimestampMs,
    expires_at_ms: TimestampMs,
}

impl EscalationBrief {
    pub const MAX_CHANGE_KINDS: usize = 4;
    pub const MAX_COUNT_PER_KIND: u8 = 16;
    pub const MAX_LIFETIME_MS: TimestampMs = PLAN_WINDOW_MS;

    /// Ask about current context when the caller has no change history.
    pub fn for_current_context(
        context: Availability,
        judgment: Judgment,
        created_at_ms: TimestampMs,
        expires_at_ms: TimestampMs,
    ) -> Result<Self, BriefError> {
        let brief = Self {
            changes: Vec::new(),
            context,
            judgment,
            created_at_ms,
            expires_at_ms,
        };
        brief.validate(created_at_ms)?;
        Ok(brief)
    }

    pub fn builder(
        context: Availability,
        judgment: Judgment,
        created_at_ms: TimestampMs,
        expires_at_ms: TimestampMs,
    ) -> EscalationBriefBuilder {
        EscalationBriefBuilder(Self {
            changes: Vec::new(),
            context,
            judgment,
            created_at_ms,
            expires_at_ms,
        })
    }

    /// Recheck freshness at use. The deadline is exclusive.
    pub fn validate(&self, now_ms: TimestampMs) -> Result<(), BriefError> {
        if !matches!(
            self.expires_at_ms.checked_sub(self.created_at_ms),
            Some(1..=Self::MAX_LIFETIME_MS)
        ) {
            return Err(BriefError::InvalidLifetime);
        }
        if now_ms < self.created_at_ms {
            return Err(BriefError::NotYetValid);
        }
        if now_ms >= self.expires_at_ms {
            return Err(BriefError::Expired);
        }
        Ok(())
    }

    /// Render the current brief using fixed labels in category order.
    /// Timing stays local. The active disclosure gates also check the resulting line.
    pub fn summary_line(&self, now_ms: TimestampMs) -> Result<String, BriefError> {
        self.validate(now_ms)?;
        let mut line = String::from("changes=");
        if self.changes.is_empty() {
            line.push_str("unknown");
        }
        for (index, (kind, count)) in self.changes.iter().enumerate() {
            if index > 0 {
                line.push(',');
            }
            write!(line, "{}={count}", kind.label()).expect("writing to String is infallible");
        }
        let context = match self.context {
            Availability::Observed => "observed",
            Availability::TemporarilyUnavailable => "temporarily_unavailable",
            Availability::Unavailable => "unavailable",
        };
        write!(
            line,
            " context={context} judgment={}",
            self.judgment.label()
        )
        .expect("writing to String is infallible");
        if !TaintSet::allows_plan(|gate| gate.check_text(&line) == Verdict::Allow) {
            return Err(BriefError::DisclosureBlocked);
        }
        Ok(line)
    }

    pub(crate) fn expires_at_ms(&self) -> TimestampMs {
        self.expires_at_ms
    }
}

#[must_use]
pub struct EscalationBriefBuilder(EscalationBrief);

impl EscalationBriefBuilder {
    /// Add one category and its observed count. An error consumes the builder.
    pub fn with_change(mut self, kind: ChangeKind, count: u8) -> Result<Self, BriefError> {
        if !(1..=EscalationBrief::MAX_COUNT_PER_KIND).contains(&count) {
            return Err(BriefError::CountOutOfRange);
        }
        let changes = &mut self.0.changes;
        let index = match changes.binary_search_by_key(&kind, |&(kind, _)| kind) {
            Ok(_) => return Err(BriefError::DuplicateChange),
            Err(index) => index,
        };
        if changes.len() >= EscalationBrief::MAX_CHANGE_KINDS {
            return Err(BriefError::TooManyChanges);
        }
        changes.insert(index, (kind, count));
        Ok(self)
    }

    pub fn build(self, now_ms: TimestampMs) -> Result<EscalationBrief, BriefError> {
        if self.0.changes.is_empty() {
            return Err(BriefError::MissingChanges);
        }
        self.0.validate(now_ms)?;
        Ok(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builder(created: TimestampMs, expires: TimestampMs) -> EscalationBriefBuilder {
        EscalationBrief::builder(
            Availability::TemporarilyUnavailable,
            Judgment::AssessUncertainty,
            created,
            expires,
        )
    }

    #[test]
    fn enforces_category_and_count_bounds() {
        assert_eq!(builder(0, 10).build(0), Err(BriefError::MissingChanges));
        for count in [0, EscalationBrief::MAX_COUNT_PER_KIND + 1, u8::MAX] {
            assert!(matches!(
                builder(0, 10).with_change(ChangeKind::Activity, count),
                Err(BriefError::CountOutOfRange)
            ));
        }
        let full = || {
            builder(0, 10)
                .with_change(ChangeKind::Activity, EscalationBrief::MAX_COUNT_PER_KIND)
                .unwrap()
                .with_change(ChangeKind::Availability, 1)
                .unwrap()
                .with_change(ChangeKind::Resource, 1)
                .unwrap()
                .with_change(ChangeKind::Schedule, 1)
                .unwrap()
        };
        assert!(full().build(0).is_ok());
        assert!(matches!(
            full().with_change(ChangeKind::WorkContext, 1),
            Err(BriefError::TooManyChanges)
        ));
        assert!(matches!(
            full().with_change(ChangeKind::Activity, 1),
            Err(BriefError::DuplicateChange)
        ));
    }

    #[test]
    fn validates_lifetime_and_rechecks_expiry_at_render() {
        let build = |created, expires, now| {
            builder(created, expires)
                .with_change(ChangeKind::Schedule, 1)
                .unwrap()
                .build(now)
        };
        let max = EscalationBrief::MAX_LIFETIME_MS;
        for (created, expires) in [(0, 0), (1, 0), (0, max + 1), (i64::MIN, i64::MAX)] {
            assert_eq!(
                build(created, expires, created),
                Err(BriefError::InvalidLifetime)
            );
        }
        assert_eq!(build(0, max, -1), Err(BriefError::NotYetValid));
        assert_eq!(build(0, max, max), Err(BriefError::Expired));
        let brief = build(0, max, 0).unwrap();
        assert!(brief.summary_line(max - 1).is_ok());
        assert_eq!(brief.summary_line(max), Err(BriefError::Expired));
        assert_eq!(brief.summary_line(-1), Err(BriefError::NotYetValid));
        assert!(build(i64::MAX - 1, i64::MAX, i64::MAX - 1).is_ok());
    }

    #[test]
    fn summary_is_canonical_and_keeps_timing_local() {
        let summarize = |changes: [(ChangeKind, u8); 2], created| {
            builder(created, created + 10)
                .with_change(changes[0].0, changes[0].1)
                .unwrap()
                .with_change(changes[1].0, changes[1].1)
                .unwrap()
                .build(created)
                .unwrap()
                .summary_line(created)
                .unwrap()
        };
        let activity = (ChangeKind::Activity, 2);
        let work = (ChangeKind::WorkContext, 1);
        let expected = "changes=activity=2,work_context=1 context=temporarily_unavailable judgment=assess_uncertainty";
        assert_eq!(summarize([work, activity], 100), expected);
        assert_eq!(summarize([activity, work], 200), expected);
    }

    #[test]
    fn summary_fails_closed_under_active_disclosure_gate() {
        let brief = builder(0, 10)
            .with_change(ChangeKind::Activity, 1)
            .unwrap()
            .build(0)
            .unwrap();
        let taints = TaintSet::new(vec!["activity".to_owned()]);
        taints.during_plan(|| {
            assert_eq!(brief.summary_line(0), Err(BriefError::DisclosureBlocked));
        });
    }
}
