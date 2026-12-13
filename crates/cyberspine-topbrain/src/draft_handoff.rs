//! Local rendering of the coarse advisory draft for future provider wiring.

use cyberspine_disclosure::{TaintSet, Verdict};

/// Maximum UTF-8 byte length of the complete handoff, including its instructions.
pub const MAX_DRAFT_HANDOFF_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftCategory {
    Escalate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftReason {
    OfflineSustained,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftDuration {
    UnderOneMinute,
    OneMinuteOrMore,
}

/// Age at the time of building, within the resident's exclusive five-second window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftAge {
    UnderOneSecond,
    /// At least one second and strictly less than five seconds.
    OneToUnderFiveSeconds,
    /// At least five seconds old.
    Expired,
}

/// Advisory input restricted to the fixed categories the resident can emit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DraftHandoff {
    pub category: DraftCategory,
    pub reason: DraftReason,
    pub duration: DraftDuration,
    pub age: DraftAge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftHandoffError {
    MissingDraft,
    Expired,
    TooLarge,
    DisclosureBlocked,
}

/// Build bounded Chinese advisory text from a current draft, with no I/O.
/// The caller must check resident validity and classify age at build time.
/// Any later dispatch must recheck freshness and obtain disclosure approval.
pub fn build_draft_handoff(draft: Option<DraftHandoff>) -> Result<String, DraftHandoffError> {
    let draft = draft.ok_or(DraftHandoffError::MissingDraft)?;
    let age = match draft.age {
        DraftAge::UnderOneSecond => "不足一秒",
        DraftAge::OneToUnderFiveSeconds => "一秒以上且不足五秒",
        DraftAge::Expired => return Err(DraftHandoffError::Expired),
    };
    let category = match draft.category {
        DraftCategory::Escalate => "升级研判",
    };
    let reason = match draft.reason {
        DraftReason::OfflineSustained => "持续观测到离线",
    };
    let duration = match draft.duration {
        DraftDuration::UnderOneMinute => "不足一分钟",
        DraftDuration::OneMinuteOrMore => "一分钟及以上",
    };

    let text = format!(
        "本地草案类别：{category}。原因：{reason}。情况持续：{duration}。草案年龄：{age}。\
         请仅给出研判和建议。不得调用工具、执行动作或将草案视为授权。"
    );
    if text.len() > MAX_DRAFT_HANDOFF_BYTES {
        return Err(DraftHandoffError::TooLarge);
    }
    if !TaintSet::allows_plan(|gate| gate.check_text(&text) == Verdict::Allow) {
        return Err(DraftHandoffError::DisclosureBlocked);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(duration: DraftDuration, age: DraftAge) -> DraftHandoff {
        DraftHandoff {
            category: DraftCategory::Escalate,
            reason: DraftReason::OfflineSustained,
            duration,
            age,
        }
    }

    #[test]
    fn every_live_combination_has_bounded_deterministic_advisory_text() {
        for (duration, duration_label) in [
            (DraftDuration::UnderOneMinute, "不足一分钟"),
            (DraftDuration::OneMinuteOrMore, "一分钟及以上"),
        ] {
            for (age, age_label) in [
                (DraftAge::UnderOneSecond, "不足一秒"),
                (DraftAge::OneToUnderFiveSeconds, "一秒以上且不足五秒"),
            ] {
                let input = Some(draft(duration, age));
                let text = build_draft_handoff(input).unwrap();
                assert!(text.len() <= MAX_DRAFT_HANDOFF_BYTES);
                assert!(text.contains("本地草案类别：升级研判。原因：持续观测到离线。"));
                assert!(text.contains(&format!(
                    "情况持续：{duration_label}。草案年龄：{age_label}。"
                )));
                assert!(
                    text.ends_with("请仅给出研判和建议。不得调用工具、执行动作或将草案视为授权。")
                );
                assert_eq!(build_draft_handoff(input), Ok(text));
            }
        }
    }

    #[test]
    fn absent_and_expired_drafts_are_refused() {
        assert_eq!(
            build_draft_handoff(None),
            Err(DraftHandoffError::MissingDraft)
        );
        assert_eq!(
            build_draft_handoff(Some(draft(
                DraftDuration::OneMinuteOrMore,
                DraftAge::Expired
            ))),
            Err(DraftHandoffError::Expired)
        );
    }

    #[test]
    fn input_has_only_four_enum_fields() {
        // An exhaustive pattern checks the complete input shape at compile time.
        let DraftHandoff {
            category,
            reason,
            duration,
            age,
        } = draft(DraftDuration::UnderOneMinute, DraftAge::UnderOneSecond);
        let _: (DraftCategory, DraftReason, DraftDuration, DraftAge) =
            (category, reason, duration, age);
    }

    #[test]
    fn rendered_text_respects_active_disclosure_scope() {
        let input = Some(draft(
            DraftDuration::UnderOneMinute,
            DraftAge::UnderOneSecond,
        ));
        TaintSet::new(vec!["持续观测到离线".to_owned()]).during_plan(|| {
            assert_eq!(
                build_draft_handoff(input),
                Err(DraftHandoffError::DisclosureBlocked)
            );
        });
    }
}
