use super::Label::{self, *};
use cyberspine_cognition::Error::*;
use cyberspine_core::TimestampMs;

pub type Tick = (TimestampMs, &'static str, Label);

pub const CASES: &[(&str, &[Tick])] = &[
    (
        "quiet",
        &[
            (0, "low", Quiet),
            (1000, "low", Quiet),
            (60000, "low", Quiet),
        ],
    ),
    (
        "switches",
        &[
            (0, "app-a", Quiet),
            (100, "app-b", Quiet),
            (200, "app-a", Quiet),
        ],
    ),
    (
        "session",
        &[
            (0, "active", Quiet),
            (50, "idle", Quiet),
            (100, "locked", Quiet),
            (500, "active", Quiet),
        ],
    ),
    (
        "transient",
        &[(0, "low", Quiet), (100, "high", Quiet), (200, "low", Quiet)],
    ),
    (
        "sustained",
        &[
            (0, "high", Quiet),
            (100, "high", Due),
            (200, "high", Duplicate),
            (2000, "high", Duplicate),
        ],
    ),
    (
        "recurrence",
        &[
            (0, "peak", Due),
            (100, "low", Quiet),
            (200, "low", Quiet),
            (999, "peak", Blocked),
            (1000, "peak", Due),
            (2000, "peak", Duplicate),
            (3000, "low", Quiet),
            (4000, "low", Quiet),
            (5000, "peak", Due),
        ],
    ),
    (
        "changed",
        &[
            (0, "peak", Due),
            (100, "high", Quiet),
            (999, "high", Blocked),
            (1000, "high", Due),
        ],
    ),
    (
        "gaps",
        &[
            (0, "peak", Due),
            (100, "temporary", Quiet),
            (200, "unavailable", Quiet),
            (300, "app-b", Quiet),
            (1000, "peak", Duplicate),
        ],
    ),
    (
        "validation",
        &[
            (0, "peak", Due),
            (100, "bad-summary", Reject(InvalidOutput)),
            (1100, "bad-id", Reject(InvalidEvidence)),
            (1200, "private", Reject(Privacy)),
            (3100, "offline", Reject(ProviderUnavailable)),
            (7100, "peak", Duplicate),
        ],
    ),
];
