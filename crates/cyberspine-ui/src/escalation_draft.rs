//! Coarse local advice as displayed in the status window.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationDraftCategory {
    Escalate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationDraftReason {
    OfflineSustained,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationDurationBucket {
    UnderOneMinute,
    OneMinuteOrMore,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationDraftSummary {
    pub category: EscalationDraftCategory,
    pub reason: EscalationDraftReason,
    pub duration: EscalationDurationBucket,
}

impl EscalationDraftSummary {
    pub(crate) fn sentence(self) -> &'static str {
        use EscalationDraftCategory::Escalate;
        use EscalationDraftReason::OfflineSustained;
        use EscalationDurationBucket::{OneMinuteOrMore, UnderOneMinute};

        match (self.category, self.reason, self.duration) {
            (Escalate, OfflineSustained, UnderOneMinute) => {
                "网络已断开一段时间，已准备一份情况说明。"
            }
            (Escalate, OfflineSustained, OneMinuteOrMore) => "已离线较久，已准备一份情况说明。",
        }
    }
}
