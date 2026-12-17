# Derived text disclosure gate

`cyberspine-disclosure` is a portable, std-only library. The agent,
top-brain adapter and MCP snapshot path use it. Run `cargo test --offline -p
cyberspine-disclosure` on Linux.

## Threat model

A local model can copy private data into a question. A collector can hide it
in a fact kind, even on a fact with an allowed privacy label. Either can
reach a provider or client after raw payloads have been removed. Treat both
fields as untrusted. A block rejects the entire escalation or removes the
entire MCP fact. Never trim, redact a substring, retry without checks, or
return rejected input as an error. Allow still requires resident
authorization and fresh evidence.

## Rules in evaluation order

The first failure returns `Verdict::Block(Reason)`. Limits match the
[top-brain projection](top-brain-provider.md) and count original UTF-8 bytes.

| Field | Reason | Block when |
| --- | --- | --- |
| Text / kind | TooLong | More than 1,024 / 128 bytes respectively |
| Text | Control | Rust `char::is_control`, U+061C, U+200B–200F, U+2028–202E, U+2060–206F or U+FEFF, including bidi overrides and isolates |
| Text / kind | Empty | Blank text after Unicode whitespace testing, or zero-byte kind |
| Kind | InvalidKind | Anything outside ASCII `a-z0-9._-`, or a separator at either end. Repeated interior separators are permitted. |
| Both | Sensitive | Any exact case-sensitive substring from the caller's borrowed in-memory slice. No normalization. An empty entry matches everything. |
| Both | Credential | A marker or diverse run as defined below |
| Text | Address | Any literal `@`, covering email and URL userinfo even without a password or dotted host |
| Text | Path | Any slash or backslash, covering Unix roots, drive paths, UNC and device paths even inside prose |

The last two rules deliberately overblock mentions, ordinary URLs, fractions
and terms such as `I/O`. A long descriptive slug or public identifier can also
trip the credential heuristic. Measure false positives on synthetic replays
before relaxing these rules.

Markers are ASCII case-insensitive substrings. They include `sk_live_`,
`sk_test_`, `rk_live_`, `hf_`, `npm_`, `pypi-`, GitHub `gh[pousr]_` and `github_pat_`, `glpat-`,
Slack `xox[bpars]-`, `AIza`, `AKIA`, `Bearer` followed by an ASCII space,
and `-----BEGIN PRIVATE KEY`. Two short prefixes have extra conditions.

- `sk-` must start the field or follow a non-ASCII-alphanumeric character
  to avoid matching words such as `disk-space`.
- `ASIA` uses the same start condition and needs a following ASCII letter or digit.
- Either prefix also matches anywhere with at least 16 immediately following
  bytes drawn from ASCII letters, digits, hyphen and underscore.

A run is a maximal sequence of ASCII letters, digits, hyphen, underscore,
plus or forward slash. Block at 32 or more bytes with at least 12 distinct
case-sensitive bytes, or at least 8 distinct bytes if the whole run is hex.
The thresholds measure character diversity. They cannot estimate secret strength.

## Integration and audit

The trusted host supplies the complete in-memory set with
`Agent::set_sensitive` or `ResidentController::set_sensitive`. Existing
agent read handles see replacements. New sessions start with a known empty
set for the current offline fixtures and stored-read mode. Nothing discovers
taint automatically or restores it from storage. If the scope is unknown,
withhold access until configured. An empty string blocks all checked fields.
The set has no debug or serialization implementation. This does not change
local fact storage or scan existing payloads for copies of a value.

### Top brain

Before calling a [TopBrain](cognition.md), the agent checks the exact
question and every cited kind. It writes one `disclosure_attempt` or
`disclosure_blocked` entry with subject `top_brain` and null detail. A failed
write prevents invocation. A block returns cognition's `Privacy` error
without a plan. The contract has no closed template intent.

The [adapter](top-brain-provider.md) checks question and kinds at projection
and binds the immutable projection to the active taint sets. Shaping either
wire format requires the same scope and checks the configured model ID.
Fixed instructions and typed protocol constants have no free text slots. A
disclosure refusal yields `DisclosureBlocked` and maps to `Privacy`. The
agent audit records admission to the provider, so a later model ID refusal
still leaves an attempt. Only the gated bridge can issue a
[single-use dispatch](top-brain-provider.md#single-use-dispatch) after a
separate host decision on the recipient, origin, exact bytes, API and expiry.
Every later attempt requires fresh checks and approval.

The cognition trait carries no policy argument. `TaintSet::during_plan`
binds the agent set to the current thread for that synchronous call only.
Nested scopes apply all active sets. Standalone adapter tests use a known
empty set unless explicitly scoped. Do not move shaping to another thread
or defer it beyond the call without explicitly propagating scope. Standalone
projections have no ledger or recipient authorization.

### MCP

For [MCP](mcp-stdio.md) reads, the agent filters the snapshot separately
from local cognition. It removes blocked facts whole, increments the
suppressed count and clears any hypotheses on a drop. It commits one
`mcp / disclosure_blocked / fact_kind` entry with null detail per affected
snapshot in addition to the existing read audit. Either write failing makes
the view unavailable. Both direct and resident-backed reads use this path.
The stdio bridge validates the view and repeats baseline kind checks before
creating text and structured content. Injected providers own their session
checks and audit. The bridge has no ledger. There is no separate fact tool.

### Remaining work

IPC UI output and limb prompts have no dedicated disclosure checks. MCP
sensor IDs, fact IDs, source names and payload contents are outside this
kind check. The desktop resident has distinct DeepSeek judgment and
dialogue paths. Use the [judgment trial](top-brain-provider.md) and
[dialogue consent guide](winui3-client.md#对话与插件商店) for their actual
recipient and payload rules. Generalizing those rules to other recipients
remains later work. No production keyed digest or key management is implemented.
`check_with_audit` remains an optional interface for a reviewed local
`KeyedHash`. The current ledger entries omit digests, lengths and input
values. Never log the original bytes or the taint set.

## Limits and stricter option

Semantic leakage, paraphrases, confusables, encoded or split secrets,
short unrecognized credentials and covert channels through valid labels
or metadata can pass. This gate cannot validate privacy classification,
consent, recipient identity or payload safety.

For template-only escalation, let the model select a closed intent enum.
Render fixed resident-owned questions and map approved kinds through a
closed vocabulary. Reject unknown values and forbid free-text slots.
Keep the same disclosure, recipient and audit checks.
