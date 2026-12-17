# Model provider contracts and experiments

> For the current Windows model-assisted workflow, use the [DeepSeek trial](../tools/gate2-acceptance/README.md#云端判断验收). The generic adapter and experiments below document provider contracts. The two judgment roles in the desktop trial use the authorized cloud route.

Run `cargo test -p cyberspine-topbrain`. The cited projection experiment runs
in memory. Task 091 adds a separate brief-only, loopback HTTP path. Both use
existing workspace serde dependencies and synthetic fixtures. Live
compatibility, cost, performance and account eligibility remain unverified.

## Brief-only loopback Chat Completions

`GatedProvider::plan_brief` takes an `EscalationBrief` and uses the existing
local review, single-use dispatch and audit hooks. The user message is the
gated summary line with coarse change counts, context availability and
requested judgment. The remaining request fields are the configured model,
fixed system instructions, `store: false`, `stream: false` and JSON-object
response format. Brief timestamps stay local. Callers get ordered
`Advice` values with the brief's local expiry.

`LoopbackHttp` uses standard library TCP on a fixed IPv4 address
(`127.0.0.1`) and an explicit port. It sends one
`POST /v1/chat/completions` with a JSON body up to 4 KiB. The injected
`SecretProvider` supplies a borrowed bearer token for the approved provider
and origin, with a 2 KiB token limit. Use a synthetic token for loopback
validation. The key travels in the Authorization header. Debug, errors and
audit omit key and response text. The total operation runs within the
configured monotonic budget and the brief's lifetime.

The narrow HTTP profile accepts HTTP/1.1 status 200, a JSON content type and
one Content-Length. It caps response headers at 8 KiB and the body at 32 KiB.
Redirects, transfer encodings and content encodings fail closed. A valid
reply contains one stopped assistant choice. Its JSON content must declare
`no_execution_authority` and include zero to two distinct recommendations
from `review_evidence` and `ask_user`. Malformed, oversized, refused,
incomplete and tool-bearing replies return category-only errors.

The test server binds to an ephemeral IPv4 loopback port. Live-provider
testing, TLS, account integration and resident wiring are future work.

## DeepSeek brief profile

`cyberspine_topbrain::deepseek` provides offline request shaping and response
parsing for `https://api.deepseek.com`, `/chat/completions` and `deepseek-flash`.
The body uses the same gated brief, JSON-object format and `stream: false`
as loopback and omits `store`. The shared parser discards `reasoning_content`
and `usage`, and applies the same response limit and advisory checks. This
profile has fixture coverage. HTTPS transport and a live DeepSeek request
remain unverified.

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

The cited projection experiment keeps its fixtures in memory. The resident must gate a fresh context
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
- Every send requires unexpired facts. The wire `valid_until_ms`
  is the advisory ceiling, five minutes after the requesting tick. A reply
  may arrive after fact expiry. It cites historical availability and must
  still be unexpired at receipt. Recheck plan expiry before use and collect
  fresh evidence for any current-state decision. The resident owns policy,
  exact proposal binding, confirmation, cancellation, execution and audit.
  No recommendation grants permission or sends a message.

## Single-use dispatch

Pass `GatedProvider` to `CognitionLoop::step`. The host supplies an
`Adapter`, session taints, a local approval callback and a timestamp-only
block callback. The adapter alone cannot plan. The public projection,
shaping and response helpers support offline inspection and the synthetic
demo. None can call a transport or construct a grant.

1. Under all active taint scopes, validate the evidence, question, kinds
   and model. Serialize the selected wire format once.
2. The host reviews the exact bytes, API, independently selected recipient,
   origin and exclusive deadline (earliest fact expiry or plan ceiling).
   Origin uses an HTTP or HTTPS scheme, lowercase ASCII host labels and an
   explicit nonzero effective port. Supply the host separately from the port.
   URLs, userinfo, paths and IPv6 literals are outside this spike's input
   format. A refusal maps to `Privacy`.
3. Move the reviewed byte buffer into a private-field `ApprovedDispatch`.
   Its SHA-256 binding covers provider, API, expiry, scheme, port, host length,
   host and bytes. This checks consistency within the process. It provides
   no endpoint authentication or durable replay protection.
4. Consume the grant before checking the sink route, binding, scope, clock,
   budget and cancellation. Any failure burns it. Only a valid grant
   reaches `Transport::send` by value. The sink calls `deliver` with its
   final route. This consumes the grant and repeats the checks before
   invoking one write callback with the original byte slice. A changed
   provider, changed origin or declared redirect (even same-origin) prevents
   the callback from running. No reusable request or serializer is supplied.
5. For each approved attempt the host audit callback receives only the
   request tick and either `ResponseReceived` or `Failed`. A received
   response still needs validation. A failure may follow a write.
   Disclosure refusals use the separate timestamp-only block callback.

The host must assign distinct stable IDs to different destinations and
accounts, including those sharing an API. The host policy, clock, identity
mapping and sink are trusted. Rust ownership cannot prevent arbitrary code
from copying bytes it sees, lying about the route or doing its own I/O.
A future client must pin the validated route through the write and disable
automatic retries and redirects. A redirect response from a live server
can only be handled after the original request, so the client must never
forward the body. There is no live endpoint authentication or consent UI here.

The monotonic budget (1–60,000 ms) includes review. The send budget also
ends at evidence expiry. A synchronous transport must honor cancellation
and deadlines and stop reading at 32 KiB. Cancellation after entry can
discard a response but cannot undo a send. Errors contain no payload,
credentials or URLs. There is no transport retry, queue or fallback.
A later cognition tick after backoff requires a new review and grant.
The host still owns audit persistence.

## Credentials

The WinUI dialogue path uses Windows Credential Manager with a process
environment fallback. The separate judgment trial uses explicit trial
configuration. See the [credential contract](provider-secrets.md) and
[cloud trial](../tools/gate2-acceptance/README.md#云端判断验收).

For future provider integrations, follow the [local research](research-2026-12-12.md). Use per-user Windows
Credential Manager entries scoped to provider, origin and account. If needed,
evaluate a user-scoped DPAPI-protected blob under restricted local app data.
Only the resident's authenticated transport should resolve an opaque reference
just before use. Never put keys or tokens in the repository, config, command
line, prompts, logs, audit or fixtures. Minimize plaintext lifetime, support
rotation and delete on disconnect. Test same-user exposure and recovery.

## Gates for adding providers and specialist delegation

1. Verify current provider documentation, terms, account rights and model
   support. Record HTTP dependency purpose, license, maintenance and alternative.
2. Bind consent and credentials to a validated destination. Test TLS, redirects,
   proxy behavior, redaction and cancellation during connect and body reads.
3. Replay synthetic fixtures first. Measure disclosed bytes, latency, cost,
   rate limits, outages and retry duplication. Check offline local ticks.
4. Exercise one policy-scoped limb proposal, denial, cancellation, progress
   and audited result write-back before enabling real use.

## Dispatch digest dependency

Reuse workspace RustCrypto sha2 0.11.3 for the in-memory SHA-256 binding
(MIT OR Apache-2.0, cached changelog records maintenance on 2026-11-30).
The previous standard library RandomState alternative provides only a
64-bit process-local consistency check. No new transitive packages are needed.
