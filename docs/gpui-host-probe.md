# GPUI host compile probe

> Historical GPUI compile probe. Use the [WinUI client guide](winui3-client.md) for new desktop UI work and the [handoff](../HANDOFF.md) for the current GPUI approval path.

- Pin [GPUI Kit 0.13.0](https://docs.rs/crate/gpui-kit/0.13.0) for Windows window creation and text rendering. Enable only its `gpui-pre` backend feature.
- [Apache-2.0 package manifest](https://github.com/longbridge/gpui-kit/blob/main/crates/kit/Cargo.toml). The [December 7 release](https://gpui-kit.com/releases/) updates the backend and makes window opening asynchronous.
- Raw windows-rs would require Win32 window and text plumbing. egui brings an immediate-mode renderer and an integration layer. Slint introduces its declarative UI layer and build integration.
- The host has its own workspace and lockfile scope because Cargo resolves target-specific dependencies even for Linux workspace builds. The server could not resolve crates.io, so generate the host lockfile on the Windows PC before using `--locked`.
- The four rows project one static demo snapshot through the portable `Shell`. `--smoke-exit` briefly runs the platform event loop to await hidden window creation and then requests quit. It exercises startup, while a visible run is needed to check rendering.
