# ADR 0001: Clean Rust reboot on `develop`

Date: 2026-12-12
Status: accepted. The UI direction was superseded on 2026-12-15 by the
[WinUI 3 decision](../../AGENTS.md#architecture-decision-user-2026-12-15).
The GPUI preview and its remaining frontend selection support were removed in 394 and 421, respectively.

## Decision

CyberSpine restarts on a fresh `develop` branch as a Rust workspace for a
Windows-native application. Earlier branches and `CyberSpine-hitstory` remain
historical idea material. Their code, protocols, rules, and architecture are
not carried forward as constraints.

The planned product was a local fact, gating, context, permission and audit
layer for top-level AI agents. The 412 candidate has a [read-only MCP bridge](../mcp-stdio.md)
and an [isolated ACP adapter](../acp-limb-session.md). Live specialist-agent
delegation remains a [roadmap item](../roadmap.md#after-the-core-loop). The
long-lived development branch was [renamed to `dev`](../git-workflow.md#二长期分支).

The initial UI direction was GPUI Kit with an owned Fluent-style theme and windows-rs
system integration, referencing Argus's design language without copying its
AGPL code or assets.

## Consequences

- The first deliverable is a narrow vertical slice, not a platform.
- Mature components are reused behind adapters; CyberSpine owns sensing
  semantics, gating, privacy, confirmation, and audit.
- No local model, third-party plugin runtime, privileged service, or cloud
  memory in phase one.
- Every major dependency and protocol choice needs a spike or compatibility
  evidence before it becomes load-bearing.
