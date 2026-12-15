# ADR 0001: Clean Rust reboot on `develop`

Date: 2026-12-12
Status: accepted. The UI direction was superseded on 2026-12-15 by the
[WinUI 3 decision](../../AGENTS.md#architecture-decision-user-2026-12-15).

## Decision

CyberSpine restarts on a fresh `develop` branch as a Rust workspace for a
Windows-native application. Earlier branches and `CyberSpine-hitstory` remain
historical idea material. Their code, protocols, rules, and architecture are
not carried forward as constraints.

The product is a local fact/gating/context/permission/audit layer for top-level
AI agents. It exposes MCP to top-level agents and uses ACP to drive external
agents. It does not embed a general agent harness.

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
