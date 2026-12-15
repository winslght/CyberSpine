# Offline local-mind replay

> Offline model evaluation supports the later on-device runtime decision. The current Windows judgment trial uses the optional authorized cloud route described in [model provider contracts](top-brain-provider.md).

Run from the workspace root with the locked dependencies cached.

```sh
cargo test --offline --locked -p cyberspine-cognition --test replay -- --nocapture
```

The integration test drives the real `CognitionLoop::step` with injected
milliseconds, default limits, a one-second global cooldown and two fakes.
No sensing, wall clock, model, network, storage or execution is involved.
Only aggregate counters and failing case names are printed.

## Corpus

[corpus.rs](../crates/cyberspine-cognition/tests/replay/corpus.rs) is a list
of named, independent timelines. Each tuple contains increasing relative
milliseconds, a synthetic token and an expected label. Each tick creates
one fresh Internal fact with a new sample ID and a one-millisecond validity
window. Keep fixtures synthetic and free of captured or free-form user data.

- `app-a/b` represent foreground changes. Active, idle and locked are session
  states. Low, high and peak are load buckets. Temporary and unavailable
  exercise the two distinct non-observed availability states.
- The baseline asks immediately on peak or on high following high, using
  the prior validated summary. It sees no labels. A fake top brain counts
  calls and returns a valid advisory plan with no proposals.
- The validation case injects an empty summary, an unknown citation, a
  Sensitive fact and a provider failure. Failures leave the prior summary and
  successful escalation intact. Faults are spaced at retry boundaries
  (100, 1,100 and 3,100 ms), with a duplicate at 7,100 ms. Privacy is
  checked during backoff at 1,200 ms. Each successful escalation must
  correspond to exactly one brain call, with zero calls on all other ticks.

## Scoring

Labels define exact ticks, with no grace period or deferred delivery.
`due` counts Due labels and `escalated` counts successful escalations.
Each incorrect result increments `mismatches`, even when both expected
and actual results avoid a brain call.

| Label | Required result | Escalation error |
| --- | --- | --- |
| Due | Escalated | Any other result is missed |
| Duplicate | Quiet during the same episode | Sending counts as repeated |
| Quiet | Quiet | Sending counts as false |
| Blocked | Suppressed | Sending counts as false |
| Reject(error) | Exact typed error | Sending counts as false |

`suppressed` counts actual cooldown blocks. Both changed and recurring load
must be blocked at 999 ms and eligible at 1,000 ms if asked again.
Rejection counts distinguish typed schema failures (InvalidOutput or
LimitExceeded), invalid evidence and privacy. ProviderUnavailable counts
as offline. Wire decoding is outside this test. A separate scorer test
deliberately mislabels samples to exercise nonzero error counts.

## Local model experiment

Run the offline comparison and print one JSON object from the workspace root.

```sh
cargo run --offline --locked -q -p cyberspine-localmodel --example score
```

The [checked baseline](local-mind-baselines.json) is compared with two fresh
runs in tests. Each provider gets eight independent timelines in `cases`.
The ninth, `fault_injection`, always uses the rule fixture so the model
never sees fault tokens. Sum the two groups for corpus totals. The peak-only
fake misses two of seven natural due ticks and skips one expected cooldown
block. The rule misses none. Both have zero false or repeated escalations.

The experimental harness receives events only via `CognitionLoop::step`.
The caller gates facts and supplies a trusted, increasing snapshot timestamp
in milliseconds. Only a single synthetic fact with matching stream, token,
availability and Internal-or-lower privacy passes projection. IDs stay local.
The prior assessment is a closed enum. Only quiet or escalate is accepted.
A provider call requires an Internal fact.
The harness binds any escalation to the sole fact with a fixed question and
800/1000 fixture confidence. There is no action authority or resident wiring.

Defaults allow six provider attempts and one escalation request per rolling minute,
muted from 22:00 through 06:59 UTC. Duplicate or regressing event times,
and quiet hours return LimitExceeded before wake. Exhausting the inference
budget blocks provider attempts.
Failed attempts count. Admission refusals do not increase backoff.
The harness maps provider-side size errors to InvalidOutput after admission.
Exhausted noise budget yields quiet before loop deduplication.
The score example starts at synthetic noon UTC and inserts a full rolling
minute between timelines. It keeps the quiet gate active and sets both
rolling caps to ten to accommodate the nine-event recurrence burst.
These gates use replay time. They do not pace requests in wall time.
Each event admits at most one attempt. Gaps and quiet hours generate no
requests, and there is no background generation or automatic retry.

The caller waits up to two seconds by default (five-second ceiling).
Late results are discarded. A timed-out worker blocks further workers on
that harness until it returns. This bounds waiting but cannot forcibly stop
third-party code or guarantee cancellation inside a server. HTTP operations
share the deadline. Responses require a Content-Length and connection close,
at most 8 KiB including headers.

### Wake decision audit

After `LocalMind::perceive`, `Harness::last_wake_audit()` returns the latest
local outcome, including a rejection. `Display` emits a single ASCII line
of at most 90 bytes with four fixed fields and no trailing newline.

```text
source=rules-only decision=escalate latency=unknown reason=sustained-load
```

Callers with an actual wake outcome can use
`WakeAudit::from_decision(decision, reason, model_state)` directly.
Pass the final `Decision` as `Some` or use `None` when there is no decision.
`WakeReason` supplies a fixed label, including `Unknown` when the cause
is unknown. `WakeModelState::RulesOnly` records a rules-only evaluation,
`WakeModelState::None` records `source=no-model` when no model ran, and
`WakeModelState::Unknown` records `source=no-model-unknown` when model
provenance is unknown. Construction only takes these values and always
emits `latency=unknown`.

`rules-only` means inference was skipped. `no-model-unknown` means there
is no accepted model verdict. Its reason code distinguishes a gate that
prevented the call, an unverified provider result, and provider failure or
invalid output. `decision=unknown` means there is no decision to report.
An invalid-output fallback records the local `quiet` decision with
`reason=invalid-output-fallback`. When the noise budget suppresses a rule
or model wake, the line records `quiet` with `reason=noise-budget`.

`model` requires a timely, accepted result from a provider that reports
model provenance. Harness elapsed time for that result is bucketed as
`lt-100ms`, `100-999ms`, or `ge-1s`. Other entries use `latency=unknown`.
The line carries no payload, confidence, or exact timing. The caller can
read it before the next `perceive` call replaces it.

## Legacy JSON experiment (schema version 1)

The no-argument score command preserves the checked `rule` and `fake` score groups. The rule
uses no model. The legacy fake uses JSON through `Harness::new_legacy` and
`Response::decode`. The separate offline adapter also retains the JSON API. The top-level `budget` gives the replay gates and per-call
limits. The new 256 prompt-token limit is an experimental guardrail.
The existing generation cap is 64 tokens and the deadline is 2,000 ms.
The client requests the generation cap and checks both counts after
completion. It cannot prevent excess computation on the server.

Only the eight natural timelines contribute to each model's `usage`.

- `attempts` counts admissions, including failures and attempts blocked by
  an outstanding worker. `admission_denied` counts gate refusals.
  Cognition backoff can skip events before admission.
- `latency_ms` is the sum across attempts. `max_latency_ms` is the worst
  attempt. Measured times cover dispatch through return, rounded up to
  milliseconds. They exclude model startup and time between events.
- `prompt_tokens` and `generated_tokens` sum reported counts even when
  the inner JSON is rejected. `missing_usage` counts attempts without
  usable counters. In that case totals are partial.
- `budget_exceeded` flags a rolling cap hit, noise suppression, deadline
  breach or token overrun. Inspect `noise_suppressed`, `latency_exceeded`
  and `tokens_exceeded` for counts. A quiet-hours refusal alone is expected.
  Late and over-token results cannot escalate.
- `fake.usage.source` is `fixture`. Its 35 attempts each cost a synthetic
  10 ms, 96 prompt tokens and 12 generated tokens. These constants test
  accounting only. The fake passes through the same strict JSON decoder.

## Rule-first scoring (schema version 3)

`classify(Request)` decides quiet when availability is non-observed. For
observed input it requests wake on peak, or on high with a prior high
assessment. It decides quiet for the remaining categories. The harness
uses the current category as the summary and applies its quiet hours and
wake quota. Cognition still controls duplicate and cooldown suppression.

The rule covers all categories in the current projection. Across the
balanced 26-tick corpus it decides all 26 ticks, including the ticks that
cognition later suppresses. The 13 wakes match the replay labels. There
are no ambiguous ticks to send to a provider. Adding a residue requires
evidence for a case the current rule cannot settle.

```sh
CARGO_TARGET_DIR=/opt/codex-work/target-personal cargo test --offline --locked -p cyberspine-localmodel --features llama-http
CARGO_TARGET_DIR=/opt/codex-work/target-personal cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --fake
CARGO_TARGET_DIR=/opt/codex-work/target-personal cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --llama
```

The two scoring commands use the same harness. Each report's `usage`
includes `decided_by_rule`, `residue`, `invalid`, `attempts` and
`generated_tokens`. For the balanced corpus expect 26 rule decisions,
zero residue, zero invalid completions, zero attempts and zero generated
tokens. An empty latency or validity statistic reflects zero attempts.
The entry point also accepts the natural replay by dropping
`--qwen-benchmark`. Its comparison uses the checked legacy baselines.
The existing `--fixture peak` entry point exposes a synthetic loopback
server when run manually. The current rule covers that replay too.

The runner caps the replay at 35 cases, two seconds per tick and 60 seconds
total. Transport and budget failures terminate the run with a partial
report and exit status 1. Inspect `abort_reason`, `budget_pass` and the
number of scored ticks. Reported token counts remain visible for invalid
completions. A token overrun also flags a budget breach.

## Residue wire contract

The llama.cpp adapter requests native `/completion` on 127.0.0.1:8080
at temperature zero, seed 42 and a two-token cap. A grammar admits one
ASCII character, `Q` for quiet or `E` for wake. The second token allows
for an end-of-generation token. The prompt includes only the current and
prior categories and a binary question. The decoder compares exact bytes,
including whitespace, and requires a complete response with usable token
counts. Invalid output counts as invalid and yields quiet in the harness.
The server can report an overrun, which the adapter and harness reject.
The local wake quota and cognition gates still apply to a valid `E`.

To repeat the bounded replay on the VM, use an already provisioned
Qwen2.5-0.5B-Instruct Q4_K_M GGUF and local llama.cpp b8075. Start a
dedicated CPU server in the foreground with `--host 127.0.0.1 --port 8080
-ngl 0 -c 2048 -t 4 -np 1`, then use the `--llama` command above.
The balanced replay exercises the dispatch gate. Real server compatibility,
token accounting and model quality on actual residue remain unverified.

On Windows, set `CARGO_TARGET_DIR` to your shared Windows target directory.
Use the same server flags with your local executable and GGUF paths.

```powershell
$env:CARGO_TARGET_DIR = 'C:\codex-work\target-personal'
& 'C:\models\llama-server.exe' -m 'C:\models\qwen2.5-0.5b-instruct-q4_k_m.gguf' --host 127.0.0.1 --port 8080 -ngl 0 -c 2048 -t 4 -np 1
```

In a second PowerShell window at the workspace root, set the same target
directory and run the bounded replay. Stop the server with Ctrl+C.

```powershell
$env:CARGO_TARGET_DIR = 'C:\codex-work\target-personal'
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --llama
```

## Regression evidence

On the nine synthetic timelines, the original loop escalated six of eight
due ticks. In the recurrence case it treated the peak at 999 ms as quiet
and missed both the 1,000 ms and 5,000 ms peaks. The fixed loop escalates
all eight, with zero repeated or false escalations, two cooldown blocks,
one rejection each for schema, evidence and privacy, one simulated outage
and zero mismatches.

The [episode rule](cognition.md) keeps the last successful timestamp across
quiet intervals. It assumes source and kind identify a comparable stream.
The recurrence fixture now supplies two fresh quiet low readings before
each return to peak. This exercises sustained recovery while preserving the
999/1,000 ms cooldown boundary and the checked aggregate scores. Separate
loop tests cover numeric oscillation, repeated samples and retry caps.

## Adapter choice

Use the [llama.cpp server native completion contract](https://github.com/ggml-org/llama.cpp/blob/b8075/tools/server/README.md)
for one non-streaming completion with a constrained grammar and a JSON
transport envelope.
This avoids chat role templates and tool dispatch for the first experiment.
Reuse workspace serde 1.0.230 and serde_json 1.0.157 (both maintained,
MIT OR Apache-2.0, already locked) for typed serialization and strict
decoding instead of a custom JSON parser. Rust std TCP suffices for the
fixed loopback, connection-close subset. Revisit a maintained HTTP client
before supporting broader framing or transports. No new external packages.
