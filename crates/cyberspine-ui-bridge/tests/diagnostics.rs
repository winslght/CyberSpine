// The Windows file opener and named pipes stay behind their platform boundary.
// Exercise the same JSON writers on other hosts.
#![cfg(not(windows))]

#[path = "../src/diagnostics.rs"]
mod diagnostics;
