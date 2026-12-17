# Windows compile checklist

> Historical Rust and GPUI build inventory. Preview build commands refer to the former source tree. The [WinUI client guide](winui3-client.md) documents current Windows packaging, development builds and desktop entry points.

Inventory against dev b3602c5. Paths below are relative to `crates/`.
There were 17 Rust sites mentioning Windows, including test, negative and
`cfg!` cases, plus four Cargo dependency tables. None used
`target_os = "windows"`. To refresh the list from the repository root run
`git grep -n -E 'cfg.*windows' -- '*.rs' '*/Cargo.toml'`.

| Adapter | Gates and code reached | What still needs Windows |
| --- | --- | --- |
| cyberspine-ipc | src/lib.rs includes pipe helpers for Windows or tests and exports windows.rs on Windows. Cargo selects SHA-256 and windows-sys. | File handle ownership, QoS extension, ACL and named pipe calls, client/server trait integration and the ignored two-role test. The app's Unix-only resident CLI stays unavailable. |
| cyberspine-sensing-win | src/lib.rs includes normalize and windows modules, selects sample or the empty fallback in collect, and chooses availability in fact. src/tests.rs selects the stub test or ignored interactive smoke. Cargo selects Win32 bindings. | Native WTS, foreground, idle, power, CPU and memory calls, linking and interactive failures. |
| cyberspine-acp | src/process.rs selects process/windows.rs and imports Group. src/stdio.rs passes SystemRoot. Cargo selects JobObjects, ToolHelp and Threading bindings. | OwnedHandle, creation flags, suspended assignment, resume, cancellation, descendant cleanup and nested job failures. |
| cyberspine-executor | src/lib.rs gates WindowsOpener and its Opener implementation together. | Confirm refusal on Windows. No launch capability is implemented. |
| cyberspine-ui/host | src/main.rs selects desktop.rs and Windows main or the unsupported-platform main. Its independent manifest pins gpui-kit 0.13.0 and windows 0.62.2. | Resolve and review the host lock, check WinRT accent, keyboard fields, focus, accessibility, Mica and timer callbacks, then validate the window on desktop. |

`cyberspine-localmodel/src/lib.rs` exposes lifecycle on Linux only. Its Job
is an inference request. There is no Windows lifecycle stub to compile.
The ACP Job Object does not supervise local models.

## Evidence limits

The main lock pins windows-sys 0.61.2. Host tests type-check the sensor
adapter through an unused function pointer and exercise the opener refusal.
The sensor dispatch on Linux still returns unavailable. Check the sensing
crate separately to catch missing features hidden by workspace feature
unification. A host check cannot establish MSVC ABI, linkage or OS behavior.

The preview sits outside the workspace and has no checked-in lock. The
[Kit exports](https://docs.rs/gpui-kit/0.13.0/src/gpui_kit/lib.rs.html),
[default features](https://docs.rs/crate/gpui-kit/0.13.0/features),
[open_window signature](https://docs.rs/gpui-kit/0.13.0/gpui_kit/fn.open_window.html)
and [Context callbacks](https://docs.rs/gpui-kit/0.13.0/gpui_kit/struct.Context.html)
support the shape of the host setup. These references cover only part of
the API. The host still needs its own build.

## PowerShell on an x64 Windows PC

Use Rust 1.100+ MSVC, Visual Studio C++ tools, the Windows SDK and CMake.
Run from the repository root. Stop at the first error. The preview's first
check requires registry access and generates a separate lock for review.

```powershell
$t = 'x86_64-pc-windows-msvc'
cargo check --locked --target $t --all-targets -p cyberspine-ipc
cargo check --locked --target $t --all-targets -p cyberspine-sensing-win
cargo check --locked --target $t --all-targets -p cyberspine-acp
cargo check --locked --target $t --all-targets -p cyberspine-executor
cargo check --locked --target $t --all-targets -p cyberspine-localmodel --all-features
cargo check --locked --target $t --workspace --all-targets
cargo clippy --locked --target $t --workspace --all-targets -- -D warnings
cargo test --locked --target $t --workspace --no-run
$hostManifest = 'crates/cyberspine-ui/host/Cargo.toml'
cargo check --manifest-path $hostManifest --target $t --all-targets
cargo clippy --manifest-path $hostManifest --target $t --locked --all-targets -- -D warnings
cargo build --manifest-path $hostManifest --target $t --locked
```

Record the commit, toolchain, first failing command and redacted diagnostic.
After compilation and linking, follow the separate [pipe](local-ipc.md),
[sensor](windows-sensing.md), [containment](limb-containment.md) and
[desktop](gpui-spike.md) acceptance steps. Use an isolated account and
obtain consent before enabling any interactive sensing.
