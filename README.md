# CyberSpine

> 架构定版（2026-12-15）：后端 Rust 核心常驻；前端 C# + WinUI 3 原生客户端，关窗退出释放内存；GPUI 仅保留对照，实测后退役。详见 AGENTS.md。


CyberSpine is a local fact and permission layer for AI agents on Windows.

Top-level agents such as Codex, Antigravity, and DeepSeek Harness already provide reasoning and tool use. CyberSpine supplies what they usually lack: a privacy-bounded view of the local machine, deterministic sensory gating, traceable context, explicit user confirmation for local actions, and an audit ledger.

```text
Windows facts
  -> local gating and context projection
  -> MCP for top-level agents
  -> action proposal
  -> native user confirmation
  -> bounded execution
  -> audit result
```

## Status

This `develop` branch is a clean Rust reboot. Earlier CyberSpine branches and `CyberSpine-hitstory` are historical idea material, not the implementation base.

The first milestone is a narrow vertical slice:

1. foreground application, idle/lock/power, and basic system-load sensing;
2. a local SQLite state/event/audit ledger;
3. deterministic gating and context snapshots;
4. an MCP stdio server for read-only context and action proposals;
5. a Windows-native GPUI app for status, permissions, confirmation, and audit;
6. one bounded action: open a user-approved workspace after confirmation;
7. an ACP client for driving one external agent.

## Principles

- Facts, hypotheses, proposals, approvals, and action results are different types.
- Raw signals do not go directly to a top-level model.
- Window titles, typed content, clipboard contents, mouse coordinates, and screen pixels are not collected by default.
- MCP/ACP permission prompts are communication channels, not enforcement. Policy and audit live in CyberSpine.
- Mature protocols and components are reused behind adapters; CyberSpine owns sensing semantics, gating, privacy, confirmation, and audit.
- No local model is required for the first slice. Rules and measurements come before model-based gating.

## Development

```powershell
cargo test --workspace
cargo run -p cyberspine-app -- --diagnose
cargo run -p cyberspine-app -- --agent
cargo run -p cyberspine-app -- --context-demo
```

See [product definition](docs/product.md), [architecture](docs/architecture.md), [roadmap](docs/roadmap.md), and the [2026-12-12 research report](docs/research-2026-12-12.md).

## License

MIT. The Windows design reference Argus is AGPL-licensed; CyberSpine references its design language only and does not copy its code or assets.
