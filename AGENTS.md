# CyberSpine development guide

This branch is a clean Rust reboot. Earlier CyberSpine branches and
`CyberSpine-hitstory` are idea material only; their rules, protocols, code, and
architecture do not bind this branch.

## Product boundary

CyberSpine is a Windows-local fact, gating, context, permission, and audit
layer for top-level AI agents. It is not a general agent harness, chat product,
model runtime, plugin marketplace, remote-control tool, or desktop automation
platform.

Keep these concepts separate in types, storage, APIs, and UI:

```text
Fact -> Hypothesis -> Proposal -> Approval -> ActionResult
```

## Architecture rules

- `cyberspine-core` must not depend on Windows, GPUI, MCP, ACP, SQLite, or a
  model provider.
- Protocol and platform types stay in adapter crates; they must not leak into
  core, policy, or store.
- Each operating-system fact has one formal collector. Do not run duplicate
  samplers as a permanent compatibility strategy.
- Distinguish `observed`, `temporarily_unavailable`, and `unavailable`. An API
  returning no value is not evidence that the user did nothing.
- The resident agent is the only sensing, policy, execution, and audit point.
  UI and MCP bridges present requests and return decisions; they do not bypass
  the agent.
- Reuse mature protocols/components behind adapters. Before adding a
  dependency, record its purpose, license, maintenance state, and alternative.
  Never copy AGPL code into this MIT project.

## Privacy and safety

- Default never-collect set: window titles, typed content, clipboard contents,
  mouse coordinates, screen pixels, notification bodies, credentials, and raw
  private communications.
- Collect the least data needed, gate locally, retain briefly, and expose the
  smallest useful context.
- Every sensor can be disabled independently; disabling must stop collection,
  not merely hide output.
- Local actions require a proposal bound to exact parameters, expiry, policy
  evaluation, user confirmation, bounded execution, and audit write-back.
- Rejection creates scoped cooldown. Familiarity never becomes implicit
  approval.
- Logs and audit records must not contain secrets or raw sensitive content.

## Development workflow

- `develop` is the development mainline. Feature branches start from it.
- Research before choosing a protocol, dependency, Windows API, or storage
  format. Prefer a small spike with evidence over a large speculative design.
- Each change needs tests proportional to risk. Privacy, approval binding,
  IPC authentication, migrations, and audit integrity need adversarial tests.
- Windows sensing and UI changes need real Windows validation, including
  performance, focus behavior, DPI/theme, and failure modes.
- Do not claim a capability works from documentation or mocks alone when a
  real client, device, or operating-system check is feasible.
- Keep commits bounded and explain user-visible behavior, evidence, and
  unverified areas in the handoff.
