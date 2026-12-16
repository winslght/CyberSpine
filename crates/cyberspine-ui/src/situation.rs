//! One-line presentation of the resident's coarse situation decision.

/// Each variant pairs a decision with a reason the resident can report for it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationStatus {
    QuietContextClear,
    QuietLocked,
    QuietLongIdle,
    QuietClockNotAdvanced,
    WatchOfflineObserved,
    WatchDismissalCooldown,
    WatchAlreadyEscalated,
    WatchRecovering,
    EscalateOfflineSustained,
    UnjudgedUnknownContext,
    UnjudgedEmptyTelemetry,
    UnjudgedUnavailableTelemetry,
    UnjudgedStaleTelemetry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SituationView {
    Current(SituationStatus),
    Unavailable,
    Stale,
    StalePerception,
}

impl SituationView {
    pub fn sentence(self) -> &'static str {
        use SituationStatus::*;
        match self {
            Self::Unavailable => "暂时无法读取情况判断。",
            Self::Stale => "暂未读到当前的情况判断。",
            Self::StalePerception => "记录已有一段时间未更新，情况判断也还没更新。",
            Self::Current(status) => match status {
                QuietContextClear => "情况平稳，暂时无需提醒。",
                QuietLocked => "暂不提醒，电脑已锁定。",
                QuietLongIdle => "暂不提醒，电脑已闲置较久。",
                QuietClockNotAdvanced => "暂不提醒，读数时间没有更新。",
                WatchOfflineObserved => "继续观察，刚发现网络断开。",
                WatchDismissalCooldown => "继续观察，忽略提醒后暂缓再次提醒。",
                WatchAlreadyEscalated => "继续观察，仍处于同一次断网中。",
                WatchRecovering => "继续观察，网络正在恢复。",
                EscalateOfflineSustained => "需要留意，网络已持续断开。",
                UnjudgedUnknownContext => "还没判断，现有读数不足以判断。",
                UnjudgedEmptyTelemetry => "还没判断，还没收到读数。",
                UnjudgedUnavailableTelemetry => "还没判断，读数不可用。",
                UnjudgedStaleTelemetry => "还没判断，暂未读到当前的使用情况。",
            },
        }
    }
}
