use crate::Decision;
use std::{fmt, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    RulesOnly,
    Model,
    NoModel,
    NoModelUnknown,
}

/// Model provenance available to a caller that has no verified model verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeModelState {
    /// No model ran for this decision.
    None,
    /// The caller evaluated the wake decision using rules alone.
    RulesOnly,
    /// The caller cannot establish model provenance.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Latency {
    Under100Ms,
    Under1S,
    AtLeast1S,
}

/// Fixed, payload-free labels for a local wake decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeReason {
    PeakLoad,
    SustainedLoad,
    BelowWakeThreshold,
    TemporarilyUnavailable,
    Unavailable,
    InputRejected,
    PrivacyBlocked,
    QuietHours,
    InvalidConfig,
    NonIncreasingTime,
    NoiseBudget,
    Unknown,
}

impl WakeReason {
    fn code(self) -> &'static str {
        match self {
            Self::PeakLoad => "peak-load",
            Self::SustainedLoad => "sustained-load",
            Self::BelowWakeThreshold => "below-wake-threshold",
            Self::TemporarilyUnavailable => "temporarily-unavailable",
            Self::Unavailable => "unavailable",
            Self::InputRejected => "input-rejected",
            Self::PrivacyBlocked => "privacy-blocked",
            Self::QuietHours => "quiet-hours",
            Self::InvalidConfig => "invalid-config",
            Self::NonIncreasingTime => "non-increasing-time",
            Self::NoiseBudget => "noise-budget",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Local(WakeReason),
    InferenceBudget,
    InvalidOutput,
    InvalidOutputFallback,
    ModelVerdict,
    ModelUnverified,
    ProviderFailed,
}

impl Reason {
    fn code(self) -> &'static str {
        match self {
            Self::Local(reason) => reason.code(),
            Self::InferenceBudget => "inference-budget",
            Self::InvalidOutput => "invalid-output",
            Self::InvalidOutputFallback => "invalid-output-fallback",
            Self::ModelVerdict => "model-verdict",
            Self::ModelUnverified => "model-unverified",
            Self::ProviderFailed => "provider-failed",
        }
    }
}

/// The local wake outcome and its provenance, represented by fixed codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeAudit {
    source: Source,
    decision: Option<Decision>,
    latency: Option<Latency>,
    reason: Reason,
}

impl WakeAudit {
    /// Record a caller's wake outcome using its known model provenance.
    ///
    /// Pass `None` for `decision` if there is no decision to report.
    /// The audit always uses `latency=unknown`.
    ///
    /// ```
    /// use cyberspine_localmodel::{Decision, WakeAudit, WakeModelState, WakeReason};
    ///
    /// let audit = WakeAudit::from_decision(
    ///     Some(Decision::Quiet),
    ///     WakeReason::BelowWakeThreshold,
    ///     WakeModelState::RulesOnly,
    /// );
    /// assert_eq!(
    ///     audit.to_string(),
    ///     "source=rules-only decision=quiet latency=unknown reason=below-wake-threshold",
    /// );
    /// ```
    pub fn from_decision(
        decision: Option<Decision>,
        reason: WakeReason,
        model_state: WakeModelState,
    ) -> Self {
        let source = match model_state {
            WakeModelState::None => Source::NoModel,
            WakeModelState::RulesOnly => Source::RulesOnly,
            WakeModelState::Unknown => Source::NoModelUnknown,
        };
        Self {
            source,
            decision,
            latency: None,
            reason: Reason::Local(reason),
        }
    }

    pub(super) fn model(decision: Decision, elapsed: Duration) -> Self {
        let latency = match elapsed.as_millis() {
            0..100 => Latency::Under100Ms,
            100..1000 => Latency::Under1S,
            _ => Latency::AtLeast1S,
        };
        Self {
            source: Source::Model,
            decision: Some(decision),
            latency: Some(latency),
            reason: Reason::ModelVerdict,
        }
    }

    pub(super) fn unknown(reason: Reason) -> Self {
        Self {
            source: Source::NoModelUnknown,
            decision: None,
            latency: None,
            reason,
        }
    }

    pub(super) fn invalid_output_fallback() -> Self {
        Self {
            decision: Some(Decision::Quiet),
            ..Self::unknown(Reason::InvalidOutputFallback)
        }
    }

    pub(super) fn suppress_wake(&mut self) {
        if self.decision == Some(Decision::Escalate) {
            self.decision = Some(Decision::Quiet);
            self.reason = Reason::Local(WakeReason::NoiseBudget);
        }
    }
}

impl fmt::Display for WakeAudit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let source = match self.source {
            Source::RulesOnly => "rules-only",
            Source::Model => "model",
            Source::NoModel => "no-model",
            Source::NoModelUnknown => "no-model-unknown",
        };
        let decision = match self.decision {
            Some(Decision::Quiet) => "quiet",
            Some(Decision::Escalate) => "escalate",
            None => "unknown",
        };
        let latency = match self.latency {
            Some(Latency::Under100Ms) => "lt-100ms",
            Some(Latency::Under1S) => "100-999ms",
            Some(Latency::AtLeast1S) => "ge-1s",
            None => "unknown",
        };
        write!(
            f,
            "source={source} decision={decision} latency={latency} reason={}",
            self.reason.code()
        )
    }
}

#[cfg(test)]
#[test]
fn caller_audits_keep_provenance_and_fit_the_display_contract() {
    for (state, source) in [
        (WakeModelState::None, "no-model"),
        (WakeModelState::RulesOnly, "rules-only"),
        (WakeModelState::Unknown, "no-model-unknown"),
    ] {
        for (decision, code) in [
            (None, "unknown"),
            (Some(Decision::Quiet), "quiet"),
            (Some(Decision::Escalate), "escalate"),
        ] {
            let audit =
                WakeAudit::from_decision(decision, WakeReason::TemporarilyUnavailable, state);
            let line = audit.to_string();
            assert_eq!(
                line,
                format!(
                    "source={source} decision={code} latency=unknown reason=temporarily-unavailable"
                )
            );
            assert!(line.is_ascii() && line.len() <= 90);
        }
    }
}

#[cfg(test)]
#[test]
fn buckets_use_only_coarse_elapsed_time() {
    for (ms, bucket) in [
        (99, "lt-100ms"),
        (100, "100-999ms"),
        (999, "100-999ms"),
        (1000, "ge-1s"),
    ] {
        let audit = WakeAudit::model(Decision::Escalate, Duration::from_millis(ms));
        assert_eq!(
            audit.to_string(),
            format!("source=model decision=escalate latency={bucket} reason=model-verdict")
        );
    }
}
