# Workspace action approval

> This is the portable approval ledger contract. The Windows resident also wires a workspace opener and durable execution receipts. Verify the desktop behavior with the [Windows acceptance kit](../tools/gate2-acceptance/README.md).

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

MCP elicitation never authorizes execution. A trusted native
confirmation must display the snapshot from pending and return a decision
for that exact challenge. Authenticate the channel and fail closed on
dismissal, timeout, loss of focus where required by UI policy, or UI failure.
The NativeUser audit label records the trusted caller's assertion. This crate
cannot authenticate a human.

The registry stores exact (workspace_id, opener_id) pairs. Both IDs match
`[a-z][a-z0-9_-]{0,63}` and have distinct Rust types. Duplicate pairs fail. An
ID is an opaque lookup key even if its spelling resembles a program name. The
trusted agent builds `Registry::new(registry_revision)` and supplies
`IdentityDigests { target, opener }` to `register` for each pair. Neither the
revision nor the opaque digests come from the proposal port. Omit a pair if
resolution fails. The registry is immutable once moved into the book. Policy
must also admit the low-risk workspace at proposal and consumption. Retire old
book handles when replacing the registry. A stale handle cannot detect an
external mapping change. Never reuse a revision for a different registry.

Path resolution introduces a time-of-check/time-of-use risk. A mapping,
junction, symlink or opener binary could change after display. The portable
book binds caller-supplied values. A future executor must verify them
immediately before use and prevent substitution between verification and
launch. Fail closed if identity cannot be preserved. Never interpolate an ID
into a shell command.

## State and time

| State | Permitted next states | Effect |
|---|---|---|
| Proposed | Pending, expired | Reserves ID and pair |
| Pending | Approved, dismissed, rejected, expired | Reserves nonce for one review |
| Approved | Consumed, expired | One matching grant |
| Dismissed | None | Short pair backoff |
| Rejected | None | Long pair cooldown |
| Expired | None | Releases pair without a decision |
| Consumed | None | Burns grant without execution |

The agent supplies nondecreasing milliseconds. Each mutating command first
advances time, expiring all live entries at or after their deadline in ID
order. The agent can also call advance during idle periods. Expiry is recorded
at detection. Clock rollback fails. Invalid commands cause no further
transition. A mismatched candidate or denied policy cannot consume a grant.
The original approval remains subject to its deadline and current policy.

Only one proposal per pair can be live. Rejection blocks that pair across all
sources for the configured cooldown (minimum 2 ms). Dismissal blocks it for
one tenth of that duration rounded down, clamped to 1–5,000 ms. Both deadlines
saturate at the timestamp maximum. The pair becomes eligible at the deadline.
Terminal entries leave the active map. Proposal IDs and challenge nonces
remain reserved for the ledger lifetime, including after expiry. The agent
must supply fresh unpredictable nonzero 128-bit nonces and enforce a short
lifetime. Deterministic test values are unsuitable for production.

## Proposal rate limit

Each trusted source may admit four proposals in the rolling interval
`(now - 60_000 ms, now]` across all pairs. Admission uses the injected clock
and the last four proposed rows per source under the ledger writer lock.
Terminal decisions, reopening and switching connections do not refill the
limit. A proposal exactly 60 seconds old drops out. Excess requests return
`Error::RateLimited` without reserving an ID, emitting a proposal event or
writing a row for the request. Normal expiry of older entries still runs.
Refused requests consume no quota. This bounds admitted prompts and rows.
Repeated requests still incur ledger replay costs.

## Binding and audit

Canonical bytes in order are

1. ASCII `cyberspine/open_workspace/low/v2` followed by one zero byte.
2. Big-endian proposal ID (u128), creation and exclusive expiry (each i64).
3. Source tag (`local_mind`, `top_brain` or `mcp_client`), workspace ID and
   opener ID, each prefixed by its byte length as u8.
4. Big-endian `registry_revision` (u64).
5. Raw target identity digest (32 bytes), then raw opener identity digest
   (32 bytes).

The audit hash is SHA-256 of those bytes. The challenge and approval use
SHA-256 over the concatenation of those bytes and the 16-byte big-endian
nonce. The existing policy parameter digest omits timing and ID, so it cannot
serve as this binding. Hashes detect changes. Authority comes from private
handles and agent-owned state. Consumption checks the binding, exact snapshot,
live approved state and policy before removing the entry.

Confirmation recomputes the v2 proposal hash. Review, decisions, recovery
and consumption check the snapshot against the book's registry and ledger.
A changed revision or digest returns payload-free `Error::BindingMismatch`,
as does a v1 proposal hash or challenge binding. There is no v1 retry.
Old live rows keep their scope until expiry. Their IDs and nonces stay
reserved and existing rejection deadlines still apply.

## Durability and recovery

Use `ApprovalBook::open(path, registry, cooldown_ms)` for durable operation.
`ApprovalBook::new` uses the same transitions in an ephemeral SQLite database.
The trusted agent owns the book and the low-level ledger API. No runtime
bridge opens either one. Use a dedicated local ledger path while the resident
holds its normal exclusive Store connection. Approval handles use WAL with
normal locking and FULL synchronization so independent connections to the
same file can serialize writes.

The existing v2 audit chain is the source of truth. No schema migration is
needed. The transition encoding adds the `dismissed` tag without changing
existing tags or fields. The action name versions the ledger independently of
the canonical bytes. The reserved action `workspace_approval_v1` uses a
decimal u128 proposal ID as subject. Each row carries the injected time,
actor, state and canonical proposal hash. Additional metadata depends on the
transition.

| Transition | Additional metadata |
|---|---|
| Proposed | Source kind, exclusive expiry and SHA-256 of the workspace/opener pair |
| Pending | SHA-256 of the nonce bytes and SHA-256 of the binding hex string |
| Dismissed, rejected | Absolute backoff or cooldown deadline fixed at decision |
| Approved, consumed, expired | None |

The scope input is ASCII `workspace/v1`, a zero byte, workspace ID, a zero
byte and opener ID. Scope hashes link sources and may be guessable. Keep the
ledger private. No raw nonce, identity digest, target ID, path, prompt or
decision text enters these rows. The existing schema_meta key space holds
`approval_checkpoint_v1` with the last injected time and latest approval audit
hash. This preserves clock rollback checks even after a command with no
transition and detects a missing approval tail. Fact retention leaves approval
history intact. `drain_events` returns local notifications of committed
changes only.

Each mutation takes BEGIN IMMEDIATE before verifying the chain and replaying
history in audit ID order. Expirations, any successful transition and the
checkpoint commit together. A refused command can still commit expirations.
A second writer must observe the first commit or fail closed on contention.
Storage failures withhold the result. No clock is sampled internally.
Call `advance(now)` after opening to record outstanding expirations promptly.
Every mutation, including recovery, checks time independently.

A trusted controller can call `recover_approval(snapshot, nonce, now)` for a
live approved entry. It must supply the original snapshot and nonce from
outside the ledger. Losing either leaves the grant unusable. Recovery checks
registration and binding. Consumption rechecks the candidate, registration,
live state, deadline and current policy. A lost pending challenge can expire
without a decision. Keep registry mappings stable across reopen.

## Crash windows

- Before commit, SQLite can roll back the command. No success has been
  returned. An earlier approved state may remain live until its deadline.
- During an ambiguous commit, withhold success and consult the recovered
  ledger. Never infer success from a missing reply.
- After commit, even before the caller receives a reply, consumed is final.
  The record wins across process exit, stale handles and retries. This
  guarantees one consumption record. It makes no execution guarantee.

## Deferred and unverified

Linux tests cover file reopen, competing connections and process exit.
Power-loss behavior on physical storage remains unverified. The chain and
checkpoint assume trusted local storage. Replacing the whole database with
an older backup can rewind both. Never resume grants from a rolled-back
image. Full replay costs time and memory proportional to history. Address
bounded retention without losing replay protection or rate limits, trusted
clock and nonce provisioning, registry revision management and backup rollback
before deployment. Windows validation remains outstanding for native review,
target resolution across reparse points, Explorer identity and substitution
checks, and Explorer-only CreateProcessW confinement. These checks belong to
the Windows host. This portable crate ends at grant consumption.

## Dependency review (offline)

No new third-party packages. The MIT workspace crates cyberspine-core and
cyberspine-policy are maintained in this tree and supply the domain types,
policy check and SHA-256 via hex_digest. This reuses the existing RustCrypto
sha2 implementation instead of adding a direct hashing dependency or writing
cryptography. The existing workspace serde_json 1.0.157 (MIT OR Apache-2.0
per cached manifest, maintained upstream, current release status unchecked
offline) constructs the core Proposal parameters required by policy. The
alternative is a new typed policy interface. JSON is outside the hash format.

The durable book reuses cyberspine-store (MIT, maintained in this workspace)
for SQLite transactions and chained audit writes. A separate file journal
would duplicate recovery, locking and integrity checks. No new external crate.
