// The file opener is Windows-specific. Exercise the same JSON presentation
// and About export on other hosts without opening the real user log.
#![cfg(not(windows))]

#[path = "../src/diagnostics.rs"]
mod diagnostics;
