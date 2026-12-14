use cyberspine_cognition::PLAN_WINDOW_MS;
use cyberspine_core::{Availability, TimestampMs};
use cyberspine_disclosure::{Reason, TaintSet, Verdict};
use std::fmt::Write;

const CHANGE_SECTION_BYTES: usize = 74;
const CONTEXT_SECTION_BYTES: usize = 32;
const JUDGMENT_SECTION_BYTES: usize = 32;
const COUNT_OVERFLOW: u8 = EscalationBrief::MAX_COUNT_PER_KIND + 1;

/// The role of a blocked field, independent of its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BriefField {
    Model,
    SystemInstructions,
    CoarseBrief,
    UnbudgetedCoarseBrief,
}

/// Safe to include in diagnostics. Contains only enums.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BriefDisclosureBlock {
    pub field: BriefField,
    pub rule: Reason,
}

pub(crate) fn check_brief_text(field: BriefField, text: &str) -> Result<(), BriefDisclosureBlock> {
    TaintSet::try_plan(|gate| match gate.check_text(text) {
        Verdict::Allow => Ok(()),
        Verdict::Block(rule) => Err(BriefDisclosureBlock { field, rule }),
    })
}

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
    const ALL: [Self; 5] = [
        Self::Activity,
        Self::Availability,
        Self::Resource,
        Self::Schedule,
        Self::WorkContext,
    ];
    // Frequent, lower-signal categories yield first. Availability qualifies the
    // rest of the evidence and is the most useful count to retain.
    const DROP_ORDER: [Self; 5] = [
        Self::Activity,
        Self::WorkContext,
        Self::Resource,
        Self::Schedule,
        Self::Availability,
    ];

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
    DisclosureBlocked(BriefDisclosureBlock),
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

    /// Fold any number of already classified observations into fixed-size
    /// counters. Pass only categories eligible for disclosure. Counts are exact
    /// through 16 and bucketed as 17+ thereafter. An empty stream means unknown.
    pub fn from_observations(
        context: Availability,
        judgment: Judgment,
        created_at_ms: TimestampMs,
        expires_at_ms: TimestampMs,
        observations: impl IntoIterator<Item = ChangeKind>,
    ) -> Result<Self, BriefError> {
        let mut brief = Self::for_current_context(context, judgment, created_at_ms, expires_at_ms)?;
        let mut counts = [0; ChangeKind::ALL.len()];
        for kind in observations {
            let count = &mut counts[kind as usize];
            *count = (*count + 1).min(COUNT_OVERFLOW);
        }
        brief.changes = ChangeKind::ALL
            .into_iter()
            .zip(counts)
            .filter(|&(_, count)| count > 0)
            .collect();
        Ok(brief)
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
        let context = match self.context {
            Availability::Observed => "observed",
            Availability::TemporarilyUnavailable => "temporarily_unavailable",
            Availability::Unavailable => "unavailable",
        };
        let context = format!("context={context}");
        let judgment = format!("judgment={}", self.judgment.label());
        debug_assert!(context.len() <= CONTEXT_SECTION_BYTES);
        debug_assert!(judgment.len() <= JUDGMENT_SECTION_BYTES);
        let full_changes = render_changes(&self.changes, &[]);
        let changes = fit_changes(&self.changes, CHANGE_SECTION_BYTES);
        let line = format!("{changes} {context} {judgment}");
        check_brief_text(BriefField::CoarseBrief, &line).map_err(BriefError::DisclosureBlocked)?;
        if changes != full_changes {
            check_brief_text(
                BriefField::UnbudgetedCoarseBrief,
                &format!("{full_changes} {context} {judgment}"),
            )
            .map_err(BriefError::DisclosureBlocked)?;
        }
        Ok(line)
    }

    pub(crate) fn expires_at_ms(&self) -> TimestampMs {
        self.expires_at_ms
    }
}

fn count_label(count: u8) -> String {
    if count >= COUNT_OVERFLOW {
        format!("{COUNT_OVERFLOW}+")
    } else {
        count.to_string()
    }
}

fn render_changes(changes: &[(ChangeKind, u8)], dropped: &[ChangeKind]) -> String {
    let mut section = String::from("changes=");
    if changes.is_empty() {
        section.push_str("unknown");
        return section;
    }
    let mut omitted = 0;
    let mut separator = "";
    for &(kind, count) in changes {
        if dropped.contains(&kind) {
            omitted = (omitted + count).min(COUNT_OVERFLOW);
        } else {
            write!(
                section,
                "{separator}{}={}",
                kind.label(),
                count_label(count)
            )
            .expect("writing to String is infallible");
            separator = ",";
        }
    }
    if omitted != 0 {
        write!(section, "{separator}omitted={}", count_label(omitted))
            .expect("writing to String is infallible");
    }
    section
}

fn fit_changes(changes: &[(ChangeKind, u8)], budget: usize) -> String {
    for drop_count in 0..ChangeKind::DROP_ORDER.len() {
        let section = render_changes(changes, &ChangeKind::DROP_ORDER[..drop_count]);
        if section.len() <= budget {
            return section;
        }
    }
    // The shortest valid representation retains the named omission count.
    let section = render_changes(changes, &ChangeKind::DROP_ORDER);
    debug_assert!(section.len() <= budget);
    section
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
            assert_eq!(
                brief.summary_line(0),
                Err(BriefError::DisclosureBlocked(BriefDisclosureBlock {
                    field: BriefField::CoarseBrief,
                    rule: Reason::Sensitive,
                }))
            );
        });
    }

    #[test]
    fn small_observation_stream_keeps_exact_counts_and_canonical_order() {
        let brief = EscalationBrief::from_observations(
            Availability::Observed,
            Judgment::Prioritize,
            0,
            10,
            [
                ChangeKind::Schedule,
                ChangeKind::Activity,
                ChangeKind::Activity,
            ],
        )
        .unwrap();
        assert_eq!(
            brief.summary_line(0).unwrap(),
            "changes=activity=2,schedule=1 context=observed judgment=prioritize"
        );
    }

    #[test]
    fn overflow_removes_low_priority_categories_and_counts_omitted_observations() {
        let changes = ChangeKind::ALL.map(|kind| (kind, COUNT_OVERFLOW));
        for (budget, expected) in [
            (
                80,
                "changes=activity=17+,availability=17+,resource=17+,schedule=17+,work_context=17+",
            ),
            (
                79,
                "changes=availability=17+,resource=17+,schedule=17+,work_context=17+,omitted=17+",
            ),
            (
                74,
                "changes=availability=17+,resource=17+,schedule=17+,omitted=17+",
            ),
            (49, "changes=availability=17+,schedule=17+,omitted=17+"),
            (36, "changes=availability=17+,omitted=17+"),
            (19, "changes=omitted=17+"),
        ] {
            assert_eq!(fit_changes(&changes, budget), expected);
        }
        let mut changes = changes;
        changes[0].1 = 4;
        changes[4].1 = 2;
        assert_eq!(
            fit_changes(&changes, CHANGE_SECTION_BYTES),
            "changes=availability=17+,resource=17+,schedule=17+,omitted=6"
        );
    }

    #[test]
    fn dropping_a_category_does_not_bypass_the_disclosure_gate() {
        let brief = EscalationBrief::from_observations(
            Availability::Observed,
            Judgment::Prioritize,
            0,
            10,
            ChangeKind::ALL.into_iter().cycle().take(100),
        )
        .unwrap();
        assert!(!brief.summary_line(0).unwrap().contains("work_context"));
        for (taint, field) in [
            ("work_context", BriefField::UnbudgetedCoarseBrief),
            ("omitted", BriefField::CoarseBrief),
        ] {
            TaintSet::new(vec![taint.to_owned()]).during_plan(|| {
                assert_eq!(
                    brief.summary_line(0),
                    Err(BriefError::DisclosureBlocked(BriefDisclosureBlock {
                        field,
                        rule: Reason::Sensitive,
                    }))
                );
            });
        }
    }
}
