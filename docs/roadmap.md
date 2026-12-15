# Roadmap

> 架构定版（2026-12-15）：后端 Rust 核心常驻；前端 C# + WinUI 3 原生客户端，关窗退出释放内存；GPUI 仅保留对照，实测后退役。详见 AGENTS.md。


## M0 — Spikes and foundations

- Fresh Rust workspace, CI, product/architecture records.
- GPUI Kit spike: Mica, IME, accessibility, tray/hotkey coexistence, DPI.
- rmcp spike: MCP 2025-11-25 and 2026-07-28 stdio compatibility and
  elicitation fallback.
- ACP Client v1 spike: one external agent session, prompt, permission, cancel.
- Codex spike: app-server versus codex-acp on the same task.
- rusqlite spike: WAL, FTS5 Chinese text, single writer, backup/restore.
- Named-pipe IPC spike: ACL, authentication, single instance, lifecycle.
- Local-mind spike: measure a small model through an existing local runtime
  (for example Ollama or llama.cpp) on gated facts; record latency, memory,
  power, false escalation, and offline behavior. Do not embed a model runtime
  before this evidence exists.
- Top-brain spike: compare legitimate OpenAI account-backed access, vendor
  APIs, and OpenAI-compatible endpoints behind one provider boundary.

Exit: every spike has runnable evidence or a recorded failure that triggers the
fallback decision.

## M1 — Sensing ledger

- Core types, policy, store, sensing traits.
- Foreground application, idle/lock/power, and system-load sensors.
- State/event/audit ledger, retention, redacted diagnostics.

Exit: no periodic full enumeration while idle; lock pauses sensing; disabling a
sensor stops collection; privacy regression tests pass.

## M2 — Gating, context, MCP read-only

- Time-window integration, deduplication, cooldown, scoped suppression.
- Context projection and rule hypotheses with evidence and uncertainty.
- MCP stdio bridge and read-only tools.

Exit: MCP works without UI; restricted data never enters a snapshot; gating
decisions are auditable; the local mind can consume the same projection and
produce evidence-linked hypotheses without execution authority.

## M3 — Native app and confirmed action

- GPUI status/permissions/audit/settings, tray, hotkey, theme/Mica.
- Pending-approval state machine and confirmation window.
- Open-approved-workspace action with result write-back.
- Per-user install/uninstall and signed-update prototype.

Exit: no confirmation means no system change; confirmation executes exactly
the bound action; rejection cools down; UI failure is fail-closed.

## M4 — Top brain and specialist limbs

- ACP Client v1 lifecycle, streaming, permission, elicitation, cancellation,
  timeout, subprocess cleanup, and audit.
- At least one external agent works end to end as a limb.
- Top-level brain can receive a local-mind escalation, return a bounded plan,
  and delegate one task to a limb with progress and result write-back.
- Codex main path selected from M0 evidence.

Exit: denied permission really stops CyberSpine-controlled execution or the
external process is terminated and audited.

## M5 — Second sensor batch and real-use hardening

- Sensor batch 2 candidates are window state, Wi-Fi and power state, Explorer
  state, and aggregate I/O activity. Plan an independent, default-off opt-in
  for each sensor and declare its privacy tier and permitted fact fields.
  Keep window titles, network identifiers, file names and paths, and I/O
  contents outside these declarations. Extend existing declarations where
  applicable and keep one collector per fact.
- Approved-workspace file changes, clipboard format classes, media/do-not-
  disturb state.
- Search, export/delete, backup/restore drills.
- Performance, power, leak, and 24-hour stability measurements.
- Tune local-mind prompts, model choice, and escalation thresholds from
  measured false positives/negatives and resource use.

Exit: one week of real use with measured interruption quality, resource use,
and audit completeness.
