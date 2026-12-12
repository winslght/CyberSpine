# Architecture

## Runtime shape

CyberSpine is one Windows binary with multiple roles:

```text
cyberspine --agent       resident sensing, policy, execution, audit
cyberspine --ui          GPUI native interface
cyberspine --mcp-stdio   MCP bridge for top-level agents
cyberspine --diagnose    redacted local diagnostics
```

The agent runs in the user session. A Windows service is not part of phase one:
foreground windows, lock state, clipboard metadata, media, and confirmation UI
all belong to the interactive session.

```text
sensing adapters
  -> admission and normalization
  -> SQLite state/event/audit ledger
  -> gating and context projection
  -> MCP server / ACP client / native UI
  -> proposal and approval state machine
  -> bounded executor
  -> audit result
```

## Crate boundaries

| Crate | Responsibility |
|---|---|
| `cyberspine-core` | Fact/Hypothesis/Proposal/Approval/ActionResult types, privacy/risk levels, availability, event envelope |
| `cyberspine-policy` | permission policy, approval binding, expiry, scoped suppression and cooldown |
| `cyberspine-store` | rusqlite migrations, state/event/audit ledger, hash chain, retention/export/delete |
| `cyberspine-sensing` | sensor traits, registry, health, time-window integration |
| `cyberspine-sensing-win` | windows-rs implementations (planned) |
| `cyberspine-context` | deduplication, gating, context projection, rule hypotheses with evidence |
| `cyberspine-actions` | bounded executors for approved structured actions (planned) |
| `cyberspine-mcp` | [Read-only rmcp stdio spike](mcp-stdio.md), disconnected until agent IPC |
| `cyberspine-acp` | ACP Client v1 adapter for external agents (planned) |
| `cyberspine-ipc` | authenticated named-pipe protocol between agent, UI, and bridges (planned) |
| `cyberspine-agent` | resident process assembly, tray, lifecycle, scheduling (planned) |
| `cyberspine-ui` | GPUI Kit interface and view models (planned) |
| `cyberspine-app` | single-binary entry point and role dispatch |

Dependency direction:

```text
app -> agent/ui/mcp/acp -> context/actions/sensing/store/policy -> core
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
