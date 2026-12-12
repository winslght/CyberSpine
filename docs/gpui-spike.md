# Windows UI spike

## Dependency decision

Use a separate Windows preview host for M0. Cargo resolves even target-specific
dependencies into a workspace lock. This runner has no cached Kit or registry
access. Keep the portable models in the main workspace and defer linking the
host into the single binary until Windows validation and lock review.

* Pin [gpui-kit 0.13.0](https://docs.rs/crate/gpui-kit/0.13.0)
  ([Apache-2.0 manifest](https://github.com/longbridge/gpui-kit/blob/main/crates/kit/Cargo.toml)).
  Active [December 7 release](https://gpui-kit.com/releases/) with breaking
  async window changes. Use default components and matching gpui-pre 0.3.16
  reexports. Bare GPUI would require maintaining controls and keyboard behavior.
  Review transitive licenses and bundled assets before distribution.
* Pin Microsoft [windows 0.62.2](https://docs.rs/crate/windows/0.62.2)
  ([MIT OR Apache-2.0](https://github.com/microsoft/windows-rs)), maintained
  by Microsoft, for [UISettings.GetColorValue](https://microsoft.github.io/windows-docs-rs/doc/windows/UI/ViewManagement/struct.UISettings.html)
  with UIColorType::Accent. DWM colorization describes glass composition
  and can differ from the user accent. Fall back to a fixed blue marker.
* [Argus](https://gpui-kit.com/apps/argus/) informed visual direction only.
  No code or assets imported.

## Preview boundaries

The [window guide](https://gpui-kit.com/docs/window/) documents the Kit
Root wrapper and asynchronous open task. Initialize once, detach the task
with error logging, and keep one view entity. The shell uses a decorative system
accent sampled once at startup and Kit theme colors. Request Mica via
[WindowOptions.window_background](https://docs.rs/gpui-kit/latest/gpui_kit/struct.WindowOptions.html).
The [enum reference](https://docs.rs/gpui-kit/latest/gpui_kit/enum.WindowBackgroundAppearance.html)
served 0.12.0 when checked, so reconfirm MicaBackdrop against 0.13.0 on build.
Check whether Root paints over the material. Use --opaque if composition
fails or contrast suffers. No global hooks or automatic activation.

The [portable shell](ui-shell.md) receives deterministic fixtures through
`cyberspine_ui::preview::Preview`. F6 cycles running, paused, quiet and
locked. Each starts a fresh session with status focused and two synthetic
reviews expiring after 60 and 120 seconds. Lock hides both. A one-second
refresh runs while reviews are visible. The display uses no animations,
even when reduced motion is off. Audit history uses fixed category labels
only. Unavailable history cannot establish that nothing happened.

This is a keyboard-only preview with one GPUI focus handle. The triangle
marks logical focus within the shell. Tab and Shift+Tab follow shell order.
Escape dismisses the focused review. Enter or Space on Deny requests
denial. Ctrl+Enter within a card requests approval after one continuous
second of card focus. A local intent removes that fixture card and leaves
only a decision label. No agent calls, grants, execution, storage, audit
writes or cooldown. The labels cannot identify a real workspace for consent.

## Run on the Windows PC

Use an interactive desktop, preferably Windows 11 22H2 or newer for Mica.
Follow [Kit installation](https://gpui-kit.com/docs/installation/) with
Rust 1.100+ MSVC, VS 2022 Desktop development with C++, Windows SDK and
CMake on PATH. From the repository root in PowerShell, stop on any failure.

```powershell
rustup show active-toolchain
rustc -Vv
cmake --version
cargo test -p cyberspine-ui --locked
$manifest = 'crates/cyberspine-ui/host/Cargo.toml'
cargo check --manifest-path $manifest --target x86_64-pc-windows-msvc
cargo clippy --manifest-path $manifest --locked --all-targets -- -D warnings
cargo run --release --locked --manifest-path $manifest
cargo run --release --locked --manifest-path $manifest -- --opaque
```

First check requires registry access and generates the host's own Cargo.lock.
Retain it with the PC results for review. The application --ui role remains
planned. The preview has its own entry point.

## PC acceptance record

Record commit, lock, OS build, display scales, GPU/driver, power mode,
theme, command and pass/fail per case. Keep measurements free of other app
titles, typed text and screenshots.

1. Compare both launches on light, dark, high contrast and transparency
   disabled. Check readable foreground and visible selected heading even
   without accent. Change accent, relaunch and compare. Test remote desktop
   or unsupported composition and record startup errors and fallback.
2. Check [focus](https://gpui-kit.com/docs/focus/) from launch. Tab and
   Shift+Tab should traverse the logical list in both directions. Check
   early Ctrl+Enter, plain Enter, held keys, expiry during navigation and
   F6 while focused. Verify Alt+Tab and minimize/restore reset focus and
   clear eligibility. Check Alt+F4 and process exit. Test coexistence
   with tray menus and hotkeys. This host registers neither.
3. With Narrator and Accessibility Insights inspect status text, roles,
   logical focus, change announcements and reading order using the
   [AccessKit guidance](https://gpui-kit.com/docs/accessibility/).
   Switch Chinese/Japanese IMEs during navigation. No editable field exists,
   so preedit, candidate positioning, commit and cancellation need a later
   isolated input test using synthetic text. Never log composition.
4. Move between 100%, 125%, 150% and 200% monitors. Resize to minimum,
   maximize and restore. Check clipping, sharp glyphs, alignment and hit
   targets after each move and after display disconnect.
5. Time five release launches to first usable frame excluding build time.
   After 30 seconds warmup, sample CPU, GPU, private bytes, working set
   and handle count every 5 seconds for 5 minutes visible and minimized.
   Repeat after 100 fixture changes and 20 minimize/restore cycles. Compare
   opaque and Mica medians and peaks. Investigate sustained idle rendering,
   memory growth or leaked handles before integration.

## Linux evidence

Rust 1.100.1, x86_64-unknown-linux-gnu only. Windows host check for
x86_64-pc-windows-msvc stopped resolving gpui-kit because index.crates.io
DNS failed. Offline cache lacks Kit. Rustup target installation also failed
on read-only download storage. The separate model cross-check failed with
E0463 (missing Windows std). No host lock, Windows type check, link,
runtime, appearance, accessibility or performance result yet. Keep the host
isolated until those checks pass. Local stub smoke test without resolution:

```sh
rustc --edition 2024 -Dwarnings crates/cyberspine-ui/host/src/main.rs -o /tmp/gpui-preview-stub
/tmp/gpui-preview-stub # reports Windows required, exits 2
```
