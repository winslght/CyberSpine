# Cognition contracts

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
3. The local mind can ask one question per tick. No question or the same
   evidence values as the active escalation yields quiet. Comparison uses
   in-memory hashes of source, kind, availability and payload, ignoring
   sample ID, ordering and time. Hashes never prove identity or authorize
   anything. A validated tick with no question ends duplicate suppression
   when an observed value replaces a cited value for the same source and
   kind. Unchanged, missing, unrelated or unavailable readings alone do
   not establish recovery.
4. The caller-selected global cooldown suppresses changed or recurring
   requests. Quiet and suppressed ticks update the summary. A later tick
   may raise the change again at expiry. Nothing is queued.
5. Only the question with its confidence, citations, cited facts and limits
   goes to the top brain. A valid plan can propose scoped read-only work.
   Each task needs a distinct cancellation ID within the plan and a positive
   timeout of at most five minutes. These initial bounds are experiment
   settings. Cancellation, progress and results are data contracts only.
6. A provider error or validation failure leaves summary, last escalation
   and cooldown unchanged. This cannot undo a provider call. No state is
   persisted and no action, approval, tool invocation or audit write occurs.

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

No provider measurements or runtime selections have been made.
