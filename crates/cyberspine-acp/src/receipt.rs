use crate::{Failure, Stop};
use std::{
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Adapter identity from trusted caller configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimbKind {
    Codex,
    Agy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeCode {
    Completed,
    Failed,
    Timeout,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationBucket {
    UnderOneSecond,
    OneToTenSeconds,
    TenToSixtySeconds,
    AtLeastSixtySeconds,
}

/// Payload-free summary suitable for a resident ledger entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutcomeReceipt {
    pub limb: LimbKind,
    pub outcome: OutcomeCode,
    pub duration: DurationBucket,
    /// Whole UTC hours since the Unix epoch, or absent if the clock predates it.
    pub utc_epoch_hour: Option<u64>,
}

impl fmt::Display for OutcomeReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use DurationBucket::*;
        let limb = match self.limb {
            LimbKind::Codex => "Codex",
            LimbKind::Agy => "agy",
        };
        let duration = match self.duration {
            UnderOneSecond => "<1s",
            OneToTenSeconds => "1s to <10s",
            TenToSixtySeconds => "10s to <60s",
            AtLeastSixtySeconds => ">=60s",
        };
        write!(
            f,
            "{limb} limb outcome is {:?} (duration {duration}, ",
            self.outcome
        )?;
        match self.utc_epoch_hour {
            Some(hour) => write!(f, "UTC epoch hour {hour})."),
            None => f.write_str("UTC hour unknown)."),
        }
    }
}

/// Snapshot the final outcome before the public report fields reach the caller.
#[derive(Debug)]
pub(super) struct ReceiptDetails {
    outcome: OutcomeCode,
    duration: DurationBucket,
    utc_epoch_hour: Option<u64>,
}

impl ReceiptDetails {
    pub(super) fn new(result: Result<Stop, Failure>, elapsed: Duration, ended: SystemTime) -> Self {
        let outcome = match result {
            Ok(Stop::EndTurn) => OutcomeCode::Completed,
            Ok(Stop::Cancelled) | Err(Failure::Cancelled) => OutcomeCode::Cancelled,
            Err(Failure::Timeout) => OutcomeCode::Timeout,
            Err(Failure::Transport | Failure::Protocol) => OutcomeCode::Unknown,
            Ok(Stop::MaxTokens | Stop::MaxTurnRequests | Stop::Refusal)
            | Err(
                Failure::InvalidInput
                | Failure::OutputLimit
                | Failure::Version
                | Failure::Remote
                | Failure::Cleanup,
            ) => OutcomeCode::Failed,
        };
        let duration = match elapsed.as_secs() {
            0 => DurationBucket::UnderOneSecond,
            1..=9 => DurationBucket::OneToTenSeconds,
            10..=59 => DurationBucket::TenToSixtySeconds,
            _ => DurationBucket::AtLeastSixtySeconds,
        };
        Self {
            outcome,
            duration,
            utc_epoch_hour: ended
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs() / 3600),
        }
    }

    pub(super) fn for_limb(&self, limb: LimbKind) -> OutcomeReceipt {
        OutcomeReceipt {
            limb,
            outcome: self.outcome,
            duration: self.duration,
            utc_epoch_hour: self.utc_epoch_hour,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_keeps_only_whole_buckets_and_formats_one_bounded_line() {
        use DurationBucket::*;
        for (millis, expected) in [
            (999, UnderOneSecond),
            (1_000, OneToTenSeconds),
            (9_999, OneToTenSeconds),
            (10_000, TenToSixtySeconds),
            (59_999, TenToSixtySeconds),
            (60_000, AtLeastSixtySeconds),
        ] {
            let details = ReceiptDetails::new(
                Err(Failure::Transport),
                Duration::from_millis(millis),
                UNIX_EPOCH + Duration::from_secs(7_199),
            );
            let mut receipt = details.for_limb(LimbKind::Codex);
            assert_eq!(receipt.duration, expected);
            assert_eq!(receipt.utc_epoch_hour, Some(1));
            receipt.utc_epoch_hour = Some(u64::MAX);
            let line = receipt.to_string();
            assert!(line.starts_with("Codex limb outcome is Unknown "));
            assert!(line.len() <= 120 && line.bytes().all(|b| b.is_ascii_graphic() || b == b' '));
        }

        let receipt = ReceiptDetails::new(
            Ok(Stop::EndTurn),
            Duration::ZERO,
            UNIX_EPOCH - Duration::from_secs(1),
        )
        .for_limb(LimbKind::Agy);
        assert_eq!(
            receipt.to_string(),
            "agy limb outcome is Completed (duration <1s, UTC hour unknown)."
        );
    }
}
