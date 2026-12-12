use crate::CANCEL_GRACE;
use std::{io, time::Duration};

const MAX_MIB: u32 = 512;
const MAX_PROCESSES: u32 = 8;
const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Debug)]
pub(super) struct JobLimits {
    pub(super) memory_bytes: usize,
    pub(super) processes: u32,
    pub(super) lifetime: Duration,
}

impl JobLimits {
    pub(super) fn for_turn(timeout: Duration) -> io::Result<Self> {
        Self::derive(MAX_MIB, MAX_PROCESSES, timeout)
    }

    fn derive(mib: u32, processes: u32, timeout: Duration) -> io::Result<Self> {
        if !(1..=MAX_MIB).contains(&mib)
            || !(1..=MAX_PROCESSES).contains(&processes)
            || timeout.is_zero()
            || timeout > MAX_TIMEOUT
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Both conversions are bounded above, including on 32-bit Windows.
        Ok(Self {
            memory_bytes: mib as usize * 1024 * 1024,
            processes,
            lifetime: timeout + CANCEL_GRACE,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_job_budgets_include_the_leader_and_cancel_grace() {
        let limits = JobLimits::for_turn(Duration::from_secs(3600)).unwrap();
        assert_eq!(limits.memory_bytes, 536_870_912);
        assert_eq!(limits.processes, 8);
        assert_eq!(limits.lifetime, Duration::from_millis(3_600_250));
        let small = JobLimits::derive(1, 1, Duration::from_millis(1)).unwrap();
        assert_eq!((small.memory_bytes, small.processes), (1_048_576, 1));
        assert_eq!(small.lifetime, Duration::from_millis(251));
    }

    #[test]
    fn invalid_job_budgets_are_rejected_without_launch() {
        let second = Duration::from_secs(1);
        for (memory, processes, timeout) in [
            (0, 1, second),
            (513, 1, second),
            (u32::MAX, 1, second),
            (1, 0, second),
            (1, 9, second),
            (1, u32::MAX, second),
            (1, 1, Duration::ZERO),
            (1, 1, MAX_TIMEOUT + Duration::from_nanos(1)),
            (1, 1, Duration::MAX),
        ] {
            assert_eq!(
                JobLimits::derive(memory, processes, timeout)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
