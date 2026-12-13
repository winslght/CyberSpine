use crate::Decision;
use std::{fmt, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    RulesOnly,
    Model,
    NoModelUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Latency {
    Under100Ms,
    Under1S,
    AtLeast1S,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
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
    InferenceBudget,
    InvalidOutput,
    InvalidOutputFallback,
    ModelVerdict,
    ModelUnverified,
    ProviderFailed,
    NoiseBudget,
}

impl Reason {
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
            Self::InferenceBudget => "inference-budget",
            Self::InvalidOutput => "invalid-output",
            Self::InvalidOutputFallback => "invalid-output-fallback",
            Self::ModelVerdict => "model-verdict",
            Self::ModelUnverified => "model-unverified",
            Self::ProviderFailed => "provider-failed",
            Self::NoiseBudget => "noise-budget",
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
    pub(super) fn rules(decision: Decision, reason: Reason) -> Self {
        Self {
            source: Source::RulesOnly,
            decision: Some(decision),
            latency: None,
            reason,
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
            self.reason = Reason::NoiseBudget;
        }
    }
}

impl fmt::Display for WakeAudit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let source = match self.source {
            Source::RulesOnly => "rules-only",
            Source::Model => "model",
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
