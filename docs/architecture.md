# Architecture

## Runtime shape

Windows uses a Rust resident and an on-demand C# / WinUI 3 frontend.
The resident owns sensing, recording, judgment, policy, execution and audit.
It runs in the interactive Windows user session, with the Rust tray as a
separate entry point. On close, WinUI releases its single-instance key before
finishing its startup log. The resident keeps running. The 412 candidate
implements these paths. The [Windows PC checklist](windows-pc-acceptance.md)
covers packaged execution, foreground focus and receipt persistence.

| Entry point | Purpose |
| --- | --- |
| `CyberSpineResident.exe --launch` | Launches the Windows resident (`--agent --serve`) with local persistence and IPC. |
| `cyberspine-tray.exe` | Tray launcher and lifecycle controls. Opens WinUI when the tray window control is enabled. |
| `CyberSpine.exe` | Opens WinUI from the package root. The client is used for viewing activity and handling approvals and receipts through the Rust bridge and authenticated local pipe. See the [WinUI build](winui3-client.md). |
| `CyberSpineResident --diagnose` | Redacted local diagnostics. |

See [local IPC](local-ipc.md) for Unix resident reads and
[MCP stdio](mcp-stdio.md) for the supported bridge and diagnostic modes.

The first Windows help path uses recorded foreground and lock state to suggest
a registered workspace. The resident binds approval to that proposal,
dispatches the bounded Explorer request and records its result. Model-assisted
trials use the optional DeepSeek API. They share the resident's approval
boundary. [Try the current flow](winui3-client.md#手动试用工作区批准).

The longer-term design routes authorized context through these stages.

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

## Target cognition and delegation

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

For the current desktop judgment trial, the local assessment and optional
second-stage judgment are logical roles and both use the authorized DeepSeek
route. Deterministic rules and the resident's ledger run on the PC. The
on-device model and live specialist delegation remain later work.

## Runtime patterns borrowed from Muse

CyberSpine's runtime design may learn from Meta Muse's operating shape without
copying its implementation: a persistent main agent, delegated subagents,
scheduled and proactive work, durable memory, context compaction, handoffs,
approval gates, skills/tools, and milestone reporting. The decisive difference
is locality. Muse is primarily cloud-resident and reaches the user's world
through connectors and paired devices; CyberSpine is resident on the PC,
perceives authorized local state directly, and keeps its ledger and
deterministic rules on the machine. Basic awareness continues when the
network or provider is unavailable.

## Crate boundaries

| Crate | Responsibility |
|---|---|
| `cyberspine-core` | Fact/Hypothesis/Proposal/Approval/ActionResult types, privacy/risk levels, availability, event envelope |
| `cyberspine-policy` | permission policy, approval binding, expiry, scoped suppression and cooldown |
| `cyberspine-store` | rusqlite migrations, state/event/audit ledger, hash chain, retention/export/delete |
| `cyberspine-sensing` | sensor traits, registry, health, time-window integration |
| `cyberspine-sensing-win` | [Windows sensing adapters](windows-sensing.md) |
| `cyberspine-context` | deduplication, gating, context projection, rule hypotheses with evidence |
| `cyberspine-actions` | [Typed proposals and approval ledger](actions-approval.md) |
| `cyberspine-mcp` | [Read-only rmcp stdio bridge](mcp-stdio.md) over a local or IPC provider |
| `cyberspine-cognition` | [In-memory local-mind loop, top-brain boundary and limb proposals](cognition.md) |
| `cyberspine-localmodel` | [Synthetic replay, fake and opt-in loopback adapter](local-mind-replay.md) |
| `cyberspine-topbrain` | [Provider projections, wire validation and DeepSeek adapter](top-brain-provider.md) |
| `cyberspine-acp` | [ACP single-turn adapter](acp-limb-session.md), outside the desktop help path |
| `cyberspine-ipc` | [Authenticated Unix sockets and Windows named pipes](local-ipc.md) |
| `cyberspine-resident` | [Portable lifecycle, work budgets and source admission](resident-lifecycle.md) |
| `cyberspine-agent` | In-process registry, ledger, gated cognition and audited MCP provider |
| `cyberspine-ui` | [Portable view models](ui-shell.md) and log reading shared with the WinUI bridge |
| `cyberspine-ui-bridge` | Native bridge for [C# / WinUI 3](winui3-client.md), including permitted UI requests and review decisions |
| `cyberspine-tray` | Windows notification area and resident launching |
| `cyberspine-executor` / `cyberspine-executor-win` | Portable execution contracts and Windows workspace opening |
| `cyberspine-app` | Rust role dispatch, Windows resident and action receipt wiring |

Dependency direction:

```text
app -> agent/ui/mcp/acp/cognition -> context/actions/sensing/store/policy -> core
sensing-win -> sensing -> core
WinUI 3 -> ui-bridge -> authenticated IPC -> Rust resident
```

## External boundaries

- **MCP Server over stdio** exposes permission-scoped, read-only context.
  See [supported methods and transports](mcp-stdio.md).
- **ACP Client v1** is the direction for driving specialist agents through a
  bounded adapter. The desktop workspace action has no agent dependency.
- **Dialogue** uses `codex app-server` for installed and bundled Codex, and a
  distinct DeepSeek route. App-use lookups can run locally. Sending usage
  statistics to DeepSeek has a separate consent path. See the [client guide](winui3-client.md#对话与插件商店).
- **Plugins** can supply compatible local perception packages. They go through
  the resident [plugin host](plugin-spec.md). Online distribution and live
  specialist delegation remain later work.
- Protocol permission prompts are not enforcement. CyberSpine policy checks
  run in the agent immediately before CyberSpine executes anything.

## Data model

SQLite is the local ledger:

- current state table for replaceable snapshots;
- append-only event table for changes;
- append-only audit table with a SHA-256 hash chain;
- FTS5 over allowlisted event metadata (source, kind and key class);
- WAL mode, explicit migrations, retention by data class, export and delete.

Raw events are immutable. Derived summaries must be recomputable and cite their
evidence. Facts carry source, observation time, validity, privacy level, and
availability.

## Privacy model

Default never-collect: window titles, typed content, clipboard contents, mouse
coordinates, screen pixels, notification bodies, credentials, and raw private
communications. The optional Windows foreground-title collector has a
separate opt-in under usage recording. See [client data controls](winui3-client.md#数据与边界).

Every sensor declares:

- stable ID and capability;
- exact fields collected and fields explicitly not collected;
- event source and polling fallback, if any;
- privacy level and retention;
- health and failure behavior;
- enable/disable and rollback behavior.

## UI direction

New desktop UI work uses Microsoft XAML controls in C# and WinUI 3.
The first pages show today's overview, the recent activity timeline, and
judgment reasons. WinUI exposes a pending approval page and the resident's
receipts. Explorer behavior and receipt persistence across restart remain
Windows acceptance items. Use the [Windows acceptance checklist](winui3-client.md#windows-验收) to verify the packaged client.
