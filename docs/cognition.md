# Cognition contracts

> The contracts below describe portable cognition and the target roles. For the current Windows trial, local rules run in the resident and both model judgment stages use the optional DeepSeek path. See [architecture](architecture.md#target-cognition-and-delegation) and [Windows acceptance](../tools/gate2-acceptance/README.md).

[ADR 0002](adr/0002-local-mind-top-brain-limbs.md) defines the roles.
`cyberspine-cognition` depends only on core. The caller supplies time, a
gated snapshot and two providers. The [local model harness](local-mind-replay.md) supplies experimental
providers outside the resident.

## One tick

1. Recheck snapshot freshness, unique fact IDs, the Internal privacy cap and
   incoming hypothesis evidence before calling the local mind. The resident
   remains responsible for gating, correct privacy labels and user scope.
2. Pass the local mind the snapshot, previous summary and limits. Defaults
   allow 1,024 summary bytes, four hypotheses and three proposed tasks.
   Validate every citation against this snapshot, including on quiet ticks.
   Confidence uses thousandths. Only `NoActionAuthority` passes validation.
3. A question matching the active episode yields quiet. Compare sets of
   source, kind, availability and payload using in-memory hashes. Ignore IDs,
   order and time. For observed numeric scalars or single numeric fields
   (such as `cpu_percent` or `idle_ms`), compare the stream and field name
   without the magnitude. This suppresses jitter even on consecutive questions.
   It also folds large numeric changes into the same episode until recovery.
   Other payloads retain exact comparison. Hashes never authorize anything.
4. Rearm after **two consecutive validated ticks without a question**.
   Both must contain a single observed reading on the same cited stream,
   with a value different from its escalated value. Observation times must
   increase after the successful escalation. Gaps, unavailable or ambiguous
   readings break that stream's streak. Errors and questions reset all streaks.
   The global cooldown still runs from the last successful escalation.
   Quiet and suppressed ticks update the summary. Nothing is queued.
5. Only the question, confidence, cited evidence, tick time and limits go
   to the top brain. Each response needs one to four availability claims
   citing distinct local IDs per claim from that evidence. Advisory
   recommendations also require citations and share the task count limit
   with scoped read-only limb proposals. Each limb task needs a distinct
   cancellation ID and a positive timeout of at most five minutes.
   Cancellation, progress and results are data contracts only.
6. Provider and output validation failures preserve the summary, active
   episode and last successful escalation. Each provider has a separate
   in-memory retry delay of 1, 2, 4, 8, 16, 32 then 60 seconds, capped at 60.
   Deadlines use the caller's tick timestamp. Only a validated result from
   that provider resets its delay. Local backoff returns `Error::Backoff`
   before perception. Brain backoff suppresses eligible questions while
   local perception continues. Snapshot rejection precedes both gates.
   A local provider returning `LimitExceeded` signals pre-inference admission
   refusal and leaves retry state alone. Oversized provider replies must be
   reported as invalid output. Loop validation failures include size limits.

## Desktop wake gate

`wake_gate::decide` is a pure scheduling transition. `WakeGate::step` holds
the returned state for one resident session. Callers supply monotonic
milliseconds to the decision and Unix milliseconds to the fact projection.

| Desktop signal | Wake behavior |
| --- | --- |
| Away | Suppress non-urgent requests and increment one saturating pending count. |
| Idle | Permit at most one non-urgent evaluation per 60 seconds while idle. Suppressed requests contribute to the same count. An idle tick without a request does not wake. |
| Active | A foreground change permits one re-evaluation. Returning to active releases any pending count as one re-evaluation. Ordinary requests otherwise follow the existing loop. |
| Unknown or absent idle | Follow the existing loop immediately. Clear the pending count and restart bucket tracking on the next known reading. |
| Urgent request | Follow the existing loop in any bucket. Urgency comes from the caller's existing trusted policy. |

The first known bucket takes effect immediately. A different bucket must
remain current for five seconds across evaluations before it replaces the
stable bucket. Returning to the stable bucket cancels the transition.
Foreground changes received with an observed active bucket during a quiet
transition can contribute to the pending count. The count saturates at
65,535. A permitted idle evaluation or an active release drains it once.
The gate holds only bucket labels, timing and a count.

### Resident integration

At the resident's cognition scheduling boundary, project desktop facts with
`DesktopSignals::from_facts` before constructing model input. Feed the
authorized current idle fact on each scheduling observation and feed each
new foreground emission once. Task067 emits transitions, so a poll with no
idle event carries forward the current reading while collection is valid.
Pass `None` on disable or a collection gap and reset the gate on session
change. Unavailable, future-dated, expired or unrecognized idle readings
produce unknown. The projection reads the bucket only from observed
Internal idle facts. Foreground detection uses kind, availability and time
metadata. Keep the Sensitive foreground fact out of the context snapshot.

Use `Legacy` to follow ordinary scheduling, and `Reevaluate` to request one
ordinary evaluation with a fresh gated snapshot. `Quiet` and `Suppressed`
skip the candidate wake. A re-evaluation remains subject to evidence
validation, episode suppression, cooldown, provider backoff and resident
authorization. The pending count carries no question or evidence to replay.
The existing `CognitionLoop::step` receives a provider-admitted snapshot
and has no input for the foreground metadata or trusted urgency. This
increment exposes the scheduling seam for resident integration.

### Coarse context at escalation

`wake_gate::CoarseContext::decide_escalation(urgent, confidence_milli)` is a
pure check for an otherwise eligible escalation. It returns a
`(CoarseDecision, WakeReason)` with a fixed label available from
`WakeReason::code()`. Supply current coarse observations, caller-authorized
urgency and confidence in thousandths. The check runs without either
provider and applies the following rules in order.

1. Offline defers cloud escalation, including urgent questions (`offline_deferred`).
2. Locked or idle for at least five minutes suppresses a non-urgent question
   (`locked_suppressed` or `long_idle_suppressed`).
3. Battery raises the minimum confidence from 0 to 100 on the 0–1,000 scale
   (`battery_threshold` below the new minimum).

Use `Activity::idle_for` to bucket a known idle duration. Each `Unknown`
adds no constraint. The default context is all unknown. Offline returns
`Defer`. Activity and battery holds return `Suppress`. A clear check returns
`AllowEscalation` with `coarse_context_clear`, and the caller still owns the
remaining eligibility and authorization checks.

`CognitionLoop::step_with_context` applies the same decision to validated
local questions after the episode, retry and cooldown checks. Both hold
decisions yield `Outcome::Suppressed` with the existing reason line.
The loop updates the validated local summary. Each later attempt requires a
fresh question and evidence. The top-brain request carries no coarse context.
Resident adoption and sourcing these observations are outside this increment.

## Historical evidence

Fact validity limits admission and disclosure, including each retry. A plan
describes the cited readings **as observed**. Its exclusive expiry must be
after receipt and at most five minutes after the requesting tick. The loop
checks against injected tick time. Synchronous providers that consume time
must also check actual arrival before returning, as the [adapter](top-brain-provider.md)
does. Consumers must check expiry again and obtain fresh gated evidence
before relying on current conditions. Advice never extends a fact's lifetime.
No action, approval, tool invocation, persistence or audit write occurs here.

All prose is untrusted data. There is no command interpreter. Future adapters
must reject unknown instruction fields and direct tool calls before converting
responses to these types. The loop rejects structured direct execution intent
at each layer. Before any external sharing, the resident must apply separate
disclosure policy to derived text as well as facts. Scope resolution, permission
checks, confirmation, execution bounds and audit belong outside the models.

## Next measurements

Use the [offline replay corpus and deterministic baseline](local-mind-replay.md)
to compare providers on fixed escalation ticks. Record aggregate metrics
without prompts or payloads.

- **Local mind.** On the same Windows PC, compare Ollama, llama.cpp server
  and a loopback OpenAI-compatible endpoint with the same small model,
  quantization, prompt, context budget and sampling settings where possible.
  Record hardware and runtime versions, cold start, warm p50/p95 latency,
  idle and active CPU, peak RAM/VRAM, power relative to idle, false and
  missed escalations, invalid evidence and recovery after disconnect.
  Repeat offline and verify that no external traffic is required. Defer
  embedding a runtime until quality and resource costs justify it.
- **Top brain.** Replay identical minimal synthetic escalations through
  documented, authorized account access where supported, vendor APIs and
  OpenAI-compatible providers. Skip unavailable access paths. Compare plan
  usefulness against a fixed rubric, valid bounded proposals, direct execution
  attempts, disclosed bytes, token cost, p50/p95 latency, cancellation,
  rate limits and outage recovery. Require zero unauthorized disclosures
  and zero accepted execution attempts before considering an adapter.
  Keep credentials, protocol types and transport timeouts in adapters.

This document records the comparison method. See the [local runtime evaluation](local-model-runtime-eval.md) for the follow-up experiment plan.
