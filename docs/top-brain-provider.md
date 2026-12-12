# Top-brain provider spike

This M0 experiment runs entirely in memory. Run `cargo test -p cyberspine-topbrain`.
It uses existing workspace serde dependencies and synthetic fixtures. No HTTP
client, login, credential storage, resident wiring or limb dispatch is included.
The two wire formats are deliberately narrow test profiles. Live compatibility,
cost, performance and account eligibility remain unverified.

## Access decision

| Route | When to evaluate | What must be verified |
| --- | --- | --- |
| Vendor API | First remote baseline for an explicitly authorized API project | Supported model and schema, billing, quota, region, retention and deletion controls |
| OpenAI-compatible endpoint | Loopback for offline operation or a user-approved remote service | Actual payload support, endpoint identity, authentication, logging, forwarding and whether local mode stays offline |
| Account-backed | Only through a documented vendor integration that permits this application and use | Client registration, consent, entitlement, token scope, revocation and plan limits. Skip if unavailable |

Start with identical synthetic fixtures and compare the routes using the
[cognition measurements](cognition.md#next-measurements). A consumer login
alone establishes no API entitlement. Never extract session cookies, reuse
another client's tokens, automate private login endpoints or bypass terms.
Changing endpoints requires a new disclosure decision.

## What would leave the PC

Nothing leaves in this spike. The resident must gate a fresh context
snapshot, authorize the recipient and separately review derived text and
fact kinds for disclosure before constructing a projection. The [disclosure
gate](disclosure-gate.md) checks the question, kinds and model ID. It cannot
detect every secret or a mislabeled fact. The cognition request does not
carry snapshot expiry, so the resident must enforce that separately.

`Projection::new` rechecks **every** supplied fact against the Internal
ceiling before shaping, including unexpected extras. It requires 1–16 unique,
current facts matching the escalation citations exactly. The remote body contains

- the escalation question (at most 1,024 UTF-8 bytes), confidence in thousandths,
  fact kinds (128 bytes each), availability and zero-based references in
  request evidence order
- current time and expiry ceiling in milliseconds, proposal limit, model ID,
  fixed instructions, JSON format selection and `store: false`.

The adapter resolves references to local fact IDs when decoding claims
and recommendations. Serialization skips payloads, source names, persistent
fact IDs, deduplication keys, previous summary and history. A remote operator would also see network and
authentication metadata. Verify retention independently of request flags.

## Validation and failure

Chat Completions requires one stopped assistant text choice. Responses requires
one completed assistant message with one output text part. Refusals, tool
calls, extra outputs (including reasoning items) and incomplete replies fail
closed. Both decode the inner JSON into the same contract. Unknown metadata
is discarded. Only defined fields can survive into a plan.

- Require explicit `no_execution_authority`, one to four availability claims
  and zero to three ordered proposals. Lower caller limits apply. Every claim
  and proposal cites distinct, in-range references. A claim must match each
  cited availability, preserving temporary failures.
- Only `review_evidence` and `ask_user` are recommendations. There is no
  free-text instruction field or parameter channel. Shell, credential access,
  sensitive collection and all other action values fail validation.
- Every send and retry requires unexpired facts. The wire `valid_until_ms`
  is the advisory ceiling, five minutes after the requesting tick. A reply
  may arrive after fact expiry. It cites historical availability and must
  still be unexpired at receipt. Recheck plan expiry before use and collect
  fresh evidence for any current-state decision. The resident owns policy,
  exact proposal binding, confirmation, cancellation, execution and audit.
  No recommendation grants permission or sends a message.

For an injected fake `Provider`, pass `GatedProvider` as the brain to
`CognitionLoop::step`. Supply the session taint set, a clock and an
`on_block` callback. The bridge checks the cited evidence at projection
time under all active disclosure scopes. Only a successful projection
reaches the provider, once per admitted attempt. A privacy refusal within
the bridge reports only the requesting tick timestamp to the callback.
The host owns audit persistence. Snapshot rejection happens earlier in
cognition, before this callback. The resident's existing preflight audit
still applies when using the agent.

The fake-provider replay checks the exact projected readings and restored
citations, suppression of repeated evidence, and retries after one and two
seconds of loop backoff. No transport retries run in that replay.

`Adapter` implements cognition's `TopBrain` directly. `Plan` aliases
`TopBrainResponse`. A fixed local summary accompanies typed claims and
recommendations. Wire advice produces no limb tasks. The fake-clock loop
test sends at 100 ms with fact validity ending at 107 ms. At 110 ms it
accepts advice expiring at 300 ms with restored local citations and rejects
advice expiring at 110 ms with `ExpiredPlan`.

A single monotonic budget (1–60,000 ms) covers all attempts. Only explicit
transient failures allow up to two retries. Use zero retries when delivery is
uncertain. A transport must honor cancellation and the remaining deadline,
and stop reading at 32 KiB. The synchronous adapter can reject late results
but cannot interrupt a blocked implementation. Typed failures contain no
provider payload. Offline, cancelled, expired or invalid results produce no
plan. Keep local sensing, gating and local-mind ticks running independently.
Do not queue old evidence or silently fall back to a cloud service.

## Windows credential design only

Follow the [local research](research-2026-12-12.md). Use per-user Windows
Credential Manager entries scoped to provider, origin and account. If needed,
evaluate a user-scoped DPAPI-protected blob under restricted local app data.
Only the resident's authenticated transport should resolve an opaque reference
just before use. Never put keys or tokens in the repository, config, command
line, prompts, logs, audit or fixtures. Minimize plaintext lifetime, support
rotation and delete on disconnect. Test same-user exposure and recovery.

## Next real integration

1. Verify current provider documentation, terms, account rights and model
   support. Record HTTP dependency purpose, license, maintenance and alternative.
2. Bind consent and credentials to a validated destination. Test TLS, redirects,
   proxy behavior, redaction and cancellation during connect and body reads.
3. Replay synthetic fixtures first. Measure disclosed bytes, latency, cost,
   rate limits, outages and retry duplication. Check offline local ticks.
4. Exercise one policy-scoped limb proposal, denial, cancellation, progress
   and audited result write-back before enabling real use.
