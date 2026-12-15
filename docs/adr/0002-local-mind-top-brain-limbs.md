# ADR 0002: Local mind, top-level brain, specialist limbs

Date: 2026-12-12
Status: accepted as the target architecture. The current delivery order is in
the [roadmap](../roadmap.md).

## Decision

The target design has three cognition layers:

1. A small local model continuously or event-driven perceives gated local
   facts, maintains situation awareness, forms evidence-linked hypotheses,
   and decides what deserves escalation.
2. A stronger pluggable top-level brain provides planning and judgment through
   legitimate account-backed access or APIs.
3. Specialist agents such as Codex and Antigravity act as bounded limbs.

Deterministic sensing admission, privacy ceilings, policy, approval binding,
and audit remain outside every model. No model output is itself permission to
act.

## Rationale

Cloud agents are strong but weakly present on the user's PC. CyberSpine's
advantage is local residence: direct authorized perception, a local ledger,
offline basic awareness, and low-cost continuous attention. The local mind
spends small-model compute so the top-level brain is invoked only when its
judgment is worth the cost and context exposure.

The runtime may borrow operating patterns from Meta Muse—persistent main
agent, delegation, schedules, proactive work, memory, compaction, handoffs,
and approvals—while remaining local-first rather than cloud-resident.

## Current rollout

The Rust resident runs deterministic local rules and owns the ledger. Optional
DeepSeek cloud judgment enables the first model-assisted Windows trial. The
small on-device model and live specialist-agent delegation follow after the
first usable activity, explanation and confirmed-action loop.

## Consequences

- Local-model runtime and model choice require measured spikes on the user's
  PC before embedding anything.
- Top-brain providers sit behind one boundary; account login, vendor API, and
  OpenAI-compatible endpoints are interchangeable where terms permit.
- Limbs are orchestrated through maintained protocols such as ACP or MCP, or a
  vendor-supported app-server, rather than by embedding their internals.
- The local mind can be paused, inspected, and replaced; disabling it must
  leave deterministic sensing, policy, and audit intact.
