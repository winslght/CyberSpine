# Architecture

> 架构定版（2026-12-15）：后端 Rust 核心常驻；前端 C# + WinUI 3 原生客户端，关窗退出释放内存；GPUI 仅保留对照，实测后退役。详见 AGENTS.md。


## Runtime shape

CyberSpine is one Windows binary with multiple roles:

```text
cyberspine --agent       in-memory smoke check, then exit
cyberspine --agent --ipc DIR --store DB --sensors JSON   resident reads (Unix)
cyberspine --mcp-stdio --ipc DIR   bridge to resident (Unix)
cyberspine --ui          GPUI native interface
cyberspine --mcp-stdio   disconnected MCP transport check
cyberspine --mcp-stdio --store DB --sensors JSON   in-process agent reads
cyberspine --diagnose    redacted local diagnostics
```

The agent runs in the user session. A Windows service is not part of phase one:
foreground windows, lock state, clipboard metadata, media, and confirmation UI
all belong to the interactive session.

```text
sensing adapters
  -> admission and normalization
  -> SQLite state/event/audit ledger
  -> deterministic gating and context projection
  -> local mind: continuous perception, situation awareness, escalation
  -> top-level brain: planning, judgment, conversation
  -> specialist limbs: Codex / Antigravity / DeepSeek Harness / tools
  -> proposal and approval state machine
  -> bounded executor
  -> audit result
```

## Three cognition layers

1. **Local mind.** A small local model runs continuously or event-driven on the
   PC. It consumes only gated, privacy-labeled facts; maintains a compact
   situation model; forms hypotheses with evidence; suppresses noise; and
   escalates only meaningful change. It never directly executes consequential
   actions. Deterministic policy remains outside and above the model.
2. **Top-level brain.** A stronger model provides planning and judgment. It is
   pluggable: OpenAI account-backed access where legitimately available, other
   vendor APIs, or a local/remote OpenAI-compatible endpoint. It receives
   projections, not raw telemetry, and returns plans or proposals.
3. **Limbs.** Codex, Antigravity, DeepSeek Harness, browsers, shells, and
   future specialist agents perform bounded tasks. CyberSpine assigns work,
   scopes permissions, observes progress, cancels runaway work, and records
   results. A limb's own permission prompt is never the enforcement boundary.

## Runtime patterns borrowed from Muse

CyberSpine's runtime design may learn from Meta Muse's operating shape without
copying its implementation: a persistent main agent, delegated subagents,
scheduled and proactive work, durable memory, context compaction, handoffs,
approval gates, skills/tools, and milestone reporting. The decisive difference
is locality. Muse is primarily cloud-resident and reaches the user's world
through connectors and paired devices; CyberSpine is resident on the PC,
perceives authorized local state directly, keeps its ledger and local mind on
the machine, and continues basic awareness when the network or top-level brain
is unavailable. Local presence is a core advantage, not an implementation
detail.

## Crate boundaries

| Crate | Responsibility |
|---|---|
| `cyberspine-core` | Fact/Hypothesis/Proposal/Approval/ActionResult types, privacy/risk levels, availability, event envelope |
| `cyberspine-policy` | permission policy, approval binding, expiry, scoped suppression and cooldown |
| `cyberspine-store` | rusqlite migrations, state/event/audit ledger, hash chain, retention/export/delete |
| `cyberspine-sensing` | sensor traits, registry, health, time-window integration |
| `cyberspine-sensing-win` | [Win32 polling spike](windows-sensing.md) |
| `cyberspine-context` | deduplication, gating, context projection, rule hypotheses with evidence |
| `cyberspine-actions` | [Typed workspace proposals and in-memory approval](actions-approval.md). Execution planned |
| `cyberspine-mcp` | [Read-only rmcp stdio bridge](mcp-stdio.md) over a local or IPC provider |
| `cyberspine-cognition` | [In-memory local-mind loop, top-brain boundary and limb proposals](cognition.md) |
| `cyberspine-localmodel` | [Synthetic replay, fake and opt-in loopback adapter](local-mind-replay.md) |
| `cyberspine-topbrain` | [Offline provider projection, wire formats and plan validation](top-brain-provider.md) |
| `cyberspine-acp` | ACP Client v1 adapter for external agents (planned) |
| `cyberspine-ipc` | [Authenticated local reads](local-ipc.md) over Unix sockets, Windows pipes unverified |
| `cyberspine-resident` | [Portable lifecycle, work budgets and source admission](resident-lifecycle.md) |
| `cyberspine-agent` | In-process registry, ledger, gated cognition and audited MCP provider. Tray and scheduling planned |
| `cyberspine-ui` | [Portable view models and standalone Windows GPUI preview](gpui-spike.md) |
| `cyberspine-app` | single-binary entry point and role dispatch |

Dependency direction:

```text
app -> agent/ui/mcp/acp/cognition -> context/actions/sensing/store/policy -> core
sensing-win -> sensing -> core
ui -> ipc/core view models
```

## External boundaries

- **MCP Server over stdio** exposes context and action proposals to top-level
  agents. Read tools are permission-scoped; proposal tools never execute.
- **ACP Client v1** drives external agents such as Antigravity, DeepSeek
  Harness, Goose, or Codex through an ACP adapter.
- **Codex** gets a spike comparing `codex app-server` with `codex-acp`; only
  one becomes the maintained main path.
- Protocol permission prompts are not enforcement. CyberSpine policy checks
  run in the agent immediately before CyberSpine executes anything.

## Data model

SQLite is the local ledger:

- current state table for replaceable snapshots;
- append-only event table for changes;
- append-only audit table with a SHA-256 hash chain;
- FTS5 for local search when the event vocabulary stabilizes;
- WAL mode, explicit migrations, retention by data class, export and delete.

Raw events are immutable. Derived summaries must be recomputable and cite their
evidence. Facts carry source, observation time, validity, privacy level, and
availability.

## Privacy model

Default never-collect: window titles, typed content, clipboard contents, mouse
coordinates, screen pixels, notification bodies, credentials, and raw private
communications.

Every sensor declares:

- stable ID and capability;
- exact fields collected and fields explicitly not collected;
- event source and polling fallback, if any;
- privacy level and retention;
- health and failure behavior;
- enable/disable and rollback behavior.

## UI direction

The interface references Argus's Windows-native design language: GPUI Kit,
Mica, system accent/theme, compact Fluent controls, keyboard operation, and
low idle cost. Argus code and assets are not copied.

Phase-one pages: Status, Sensing & Permissions, Context & Audit, Settings.
Plus tray menu and a focused confirmation window.
