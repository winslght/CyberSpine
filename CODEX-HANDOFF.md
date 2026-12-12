# GPUI Windows spike handoff

Branch `feat/gpui-spike`, base `ad98664`. No push. The original checkout
has read-only Git metadata. The same files are committed on that branch
in a separate local clone and exported as `gpui-spike.bundle`. To import
into a **clean** checkout at the base, on the feature branch, run
`git fetch /path/to/gpui-spike.bundle refs/heads/feat/gpui-spike` then
`git merge --ff-only FETCH_HEAD`. The original working tree already
contains the edits.

The portable cyberspine-ui crate models the four pages and confirmation
lifecycle. The separate GPUI Kit 0.13.0 host previews disconnected data,
keyboard navigation, Mica with manual opaque fallback and startup accent.
Confirmation is model-only. No tray, hotkey, permissions mutation, IPC,
execution or change to the main binary. No Argus code or assets.

Linux Rust 1.100.1 passed workspace formatting, host formatting, workspace
Clippy with all targets and warnings denied, and 62 workspace tests including
six UI tests. The standalone Linux stub printed unavailable and returned 2.
Host dependencies are isolated from workspace checks.

Windows remains uncompiled and unmeasured. Registry DNS blocked Kit, Windows
std was missing and rustup cache writes failed. See [the PC checklist](docs/gpui-spike.md)
for commands, dependency decisions, outstanding Mica API check, focus, IME,
accessibility, DPI and performance scenarios. Review the generated host lock
and actual PC evidence before integrating the UI role.
