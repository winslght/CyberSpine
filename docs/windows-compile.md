# Windows compile checklist

Build and package on a Windows x64 PC. Use PowerShell 7, Git, Rust MSVC
(`x86_64-pc-windows-msvc`, minimum in [Cargo.toml](../Cargo.toml)), the MSVC
C++ tools, Windows SDK 10.0.26100 and the x64 .NET SDK pinned in
[global.json](../global.json). Packaging also needs Python 3, `tar` and
network access for dependencies and the pinned Codex release. The
[WinUI packaging guide](winui3-client.md#打包与双击启动) covers candidate
checkout, inputs, the ZIP and directory checks.

For Rust diagnostics, run from the repository root. Stop at the first error
and record the candidate SHA, toolchain and redacted diagnostic.

```powershell
$t = 'x86_64-pc-windows-msvc'
cargo check --locked --target $t --workspace --all-targets
cargo clippy --locked --target $t --workspace --all-targets -- -D warnings
cargo test --locked --target $t --workspace --no-run
cargo check --locked --target $t --all-targets --manifest-path crates/cyberspine-tray/Cargo.toml
```

The Rust workspace checks include Windows named pipes, native sensing, the
workspace executor and the ACP adapter. The tray has a separate manifest and
lockfile. Compile C# and native XAML with the [WinUI development build](winui3-client.md#开发构建),
or run the [local package script](../tools/Package-CyberSpine.ps1) for the
self-contained single ZIP. The former GPUI host has been retired.
See the [migration record](gpui-migration-status.md).

The 412 handoff records Linux checks, Windows GNU cross-Clippy for the tray
and C# checks on extracted components. Windows MSVC linking, native WinUI/XAML,
the actual ZIP and Windows behavior remain to be checked on the PC. Follow the
[interactive acceptance checklist](windows-pc-acceptance.md) after packaging.
