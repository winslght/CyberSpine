# Workspace action approval

`cyberspine-actions` models one low-risk action, opening a registered workspace
with a registered opener. Consumption ends this portable simulation. It makes
no OS calls and produces no ActionResult.

## Authority and threat model

The resident agent owns one ApprovalBook. It assigns the proposal ID, source,
time, expiry and current policy. A ProposalPort accepts one OpenWorkspace.
LocalMind, TopBrain and McpClient have identical proposal-only authority.
A prompt-injected limb may try to submit an approval as data, change source
or retry through another bridge. The port offers no decision method or
decision field. A compile-fail test checks the method boundary. Keep the
book, challenge and approval private to trusted agent code. Arbitrary code
with access to the book can simulate a user decision.

MCP elicitation never authorizes execution. A future trusted native
confirmation must display the snapshot from pending and return a decision
for that exact challenge. Authenticate the channel and fail closed on
dismissal, timeout, loss of focus where required by UI policy, or UI failure.
The NativeUser audit label records the trusted caller's assertion. This crate
cannot authenticate a human.

The registry stores exact (workspace_id, opener_id) pairs. Both IDs match
`[a-z][a-z0-9_-]{0,63}` and have distinct Rust types. Duplicate pairs fail.
An ID is an opaque lookup key even if its spelling resembles a program name.
The registry is immutable once moved into the book. Policy must also admit
the low-risk workspace at proposal and consumption. Changing the registry
requires invalidating outstanding approvals.

Path resolution introduces a time-of-check/time-of-use risk. A mapping,
junction, symlink or opener binary could change after display. Before adding
execution, bind the trusted registry revision and resolved identities to
confirmation, verify them immediately before use and prevent substitution
between verification and launch. Fail closed if identity cannot be preserved.
Never interpolate an ID into a shell command.

## State and time

```text
proposed -> pending -> approved -> consumed
               |
               +-----> rejected
proposed, pending, approved -> expired
```

The agent supplies nondecreasing milliseconds. Each mutating command first
advances time, expiring all live entries at or after their deadline in ID
order. The agent can also call advance during idle periods. Expiry is recorded
at detection. Clock rollback fails. Invalid commands cause no further
transition. A mismatched candidate or denied policy cannot consume a grant.
The original approval remains subject to its deadline and current policy.

Only one proposal per pair can be live. Rejection blocks that pair across all
sources until rejection time plus the configured positive cooldown, saturating
at the timestamp maximum. Terminal entries leave the active map. Proposal IDs
and challenge nonces remain reserved for the session, including after expiry.
The agent must supply fresh unpredictable nonzero 128-bit nonces and enforce
a short lifetime. Deterministic test values are unsuitable for production.

## Binding and audit

Canonical bytes in order are

1. ASCII `cyberspine/open_workspace/low/v1` followed by one zero byte.
2. Big-endian proposal ID (u128), creation and exclusive expiry (each i64).
3. Source tag (`local_mind`, `top_brain` or `mcp_client`), workspace ID and
   opener ID, each prefixed by its byte length as u8.

The audit hash is SHA-256 of those bytes. The challenge and approval bind
SHA-256 of those bytes followed by the 16-byte big-endian nonce. The existing
policy parameter digest omits timing and ID, so it cannot serve as this
binding. Hashes detect changes. Authority comes from private handles and
agent-owned state. Consumption checks the binding, exact snapshot, live
approved state and policy before removing the entry.

Drain events after every command, including errors that detected expiry.
Each transition emits only state, proposal ID, proposal hash, actor kind and
timestamp. No nonce, target IDs or free text enter the event. Treat hashes
as linkable metadata and restrict access and retention.

## Deferred and unverified

Linux tests exercise in-memory logic only. Restart loses replay history,
cooldowns and undrained audit events. Never restore grants from these hashes.
Before deployment, address durable atomic consumption and audit, restart
handling, bounded session storage and rate limits, trusted clock and nonce
generation, native Windows confirmation, path identity validation, bounded
execution and result write-back. No transport, UI or executor is connected.

## Dependency review (offline)

No new third-party packages. The MIT workspace crates cyberspine-core and
cyberspine-policy are maintained in this tree and supply the domain types,
policy check and SHA-256 via hex_digest. This reuses the existing RustCrypto
sha2 implementation instead of adding a direct hashing dependency or writing
cryptography. The existing workspace serde_json 1.0.157 (MIT OR Apache-2.0
per cached manifest, maintained upstream, current release status unchecked
offline) constructs the core Proposal parameters required by policy. The
alternative is a new typed policy interface. JSON is outside the hash format.
