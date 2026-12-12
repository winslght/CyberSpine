# Roadmap

## M0 — Spikes and foundations

- Fresh Rust workspace, CI, product/architecture records.
- GPUI Kit spike: Mica, IME, accessibility, tray/hotkey coexistence, DPI.
- rmcp spike: MCP 2025-11-25 and 2026-07-28 stdio compatibility and
  elicitation fallback.
- ACP Client v1 spike: one external agent session, prompt, permission, cancel.
- Codex spike: app-server versus codex-acp on the same task.
- rusqlite spike: WAL, FTS5 Chinese text, single writer, backup/restore.
- Named-pipe IPC spike: ACL, authentication, single instance, lifecycle.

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

Exit: MCP works without UI or a local model; restricted data never enters a
snapshot; gating decisions are auditable.

## M3 — Native app and confirmed action

- GPUI status/permissions/audit/settings, tray, hotkey, theme/Mica.
- Pending-approval state machine and confirmation window.
- Open-approved-workspace action with result write-back.
- Per-user install/uninstall and signed-update prototype.

Exit: no confirmation means no system change; confirmation executes exactly
the bound action; rejection cools down; UI failure is fail-closed.

## M4 — ACP external-agent driving

- ACP Client v1 lifecycle, streaming, permission, elicitation, cancellation,
  timeout, subprocess cleanup, and audit.
- At least one external agent works end to end.
- Codex main path selected from M0 evidence.

Exit: denied permission really stops CyberSpine-controlled execution or the
external process is terminated and audited.

## M5 — Second sensor batch and real-use hardening

- Approved-workspace file changes, clipboard format classes, media/do-not-
  disturb state.
- Search, export/delete, backup/restore drills.
- Performance, power, leak, and 24-hour stability measurements.
- Tune gating from measured false positives/negatives before considering a
  local classifier or embedding model.

Exit: one week of real use with measured interruption quality, resource use,
and audit completeness.
