//! Shared display types for recorded focus counts.

use std::fmt;

/// A count already capped by the source. The cap represents 99 or more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusCountBucket(u8);

impl FocusCountBucket {
    const CAP: u8 = 99;

    /// Values above the source cap are invalid.
    pub fn from_capped_count(count: u8) -> Option<Self> {
        (count <= Self::CAP).then_some(Self(count))
    }
}

impl fmt::Display for FocusCountBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == Self::CAP {
            f.write_str("99+")
        } else {
            fmt::Display::fmt(&self.0, f)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusCountsKind {
    NoData,
    Unknown,
    Recorded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusCountsLine {
    pub kind: FocusCountsKind,
    pub text: String,
}
