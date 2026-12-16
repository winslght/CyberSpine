// The Windows bridge runs these tests through its library module.
#![cfg(not(windows))]

#[path = "../src/daily_summary.rs"]
mod daily_summary;
