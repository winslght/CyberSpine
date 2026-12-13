# Offline local-mind replay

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
The harness binds any escalation to the sole fact with a fixed question and
800/1000 fixture confidence. There is no action authority or resident wiring.

Defaults allow six attempts and one escalation request per rolling minute,
muted from 22:00 through 06:59 UTC. Duplicate or regressing event times,
quiet hours and exhausted inference budget return LimitExceeded before wake.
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
at most 8 KiB including headers, with at most 512 bytes of model JSON.

## Reading schema version 1

The JSON preserves the checked `rule` and `fake` score groups. The rule
uses no model. The top-level `budget` gives the replay gates and per-call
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

## Bounded loopback experiment (schema version 2)

The no-argument score command retains version 1. With `llama-http`,
`--fixture peak` and `--llama` use the same bounded runner and emit version 2.
Test it without a model or a separately running server.

```sh
cargo test --offline --locked -p cyberspine-localmodel --features llama-http
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --fixture peak
```

The fixture binds an ephemeral IPv4 loopback port and answers the actual
native completion request using the peak-only rule. Its latency is measured
locally. Its token counts are canned. Replace `peak` with `absent`, `slow`,
`malformed`, `empty`, `oversized` or `over-tokens` for failure injection.
Slow mode delays the reply by three seconds and allows interrupted shutdown.
An aborted experiment prints partial JSON and exits 1. Invalid arguments exit 2.
A completed run exits 0 even when it records a regression.

Each natural tick is one case, identified by timeline and relative offset.
At most 35 cases run serially with two seconds per tick and 60 seconds for
the entire replay, excluding server setup, teardown and report formatting.
The earlier deadline bounds the worker wait and socket operations.
Scheduling and cleanup can add overhead. The first error or budget breach
ends replay. Zero retries keep one observation per input and avoid extra
work after a timeout. The separate rule-only validation group is null if
unreached. No requests contain fault labels.

- `events` records expected labels, actual outcomes or closed error names,
  matches, wall latency rounded up in milliseconds, budget status and
  reported counts (null when unavailable). `usage` measures the harness
  portion only. Check `abort_reason` as well as `budget_pass` since a
  failed connection can still be within budget.
- `comparison` version 1 subtracts checked natural mismatch counts from
  this run's count on the same corpus. Positive means lower accuracy.
  Incomplete comparisons are null. The checked file has no timing data.
  The latency flag uses the declared case and total limits.
- `operator_observed` starts with null values. Only a human operator should
  fill in fan noise and measured watts in a saved copy. Leave unobserved
  fields null. Do not include private content or raw server logs.

## Balanced Qwen 0.5B benchmark

The benchmark has 26 prelabelled synthetic ticks across nine timelines. It
expects 13 wakes and 13 no-wake outcomes. The timelines include oscillating
load, a cooldown boundary, repeated peak suppression, availability gaps
and foreground or session context. Load and context are closed categories
from the existing projection. Several peak requests differ only in prior
context, so the corpus measures a narrow synthetic rule.

```sh
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --fake
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --fixture peak
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --llama
```

The first command exercises the scoring path in process. The second exercises
the loopback fixture. The third uses a locally provisioned CPU llama.cpp
server on `127.0.0.1:8080` with the existing prompt and completion schema.
All three use the same harness, cognition loop and budget limits shown above.
The benchmark continues after invalid content, with normal cognition
backoff. Transport and budget failures stop the run. Inspect `abort_reason`
and compare `scored` to `scheduled` before interpreting the reported accuracy.

- Binary accuracy measures whether the top-level brain actually wakes.
  Errors, including backoff, count as incorrect on scored ticks. The existing
  `matched` field also checks the exact replay outcome, including cooldown.
- Schema-valid rate uses attempted calls and the existing strict decoder.
  A call skipped in backoff has no schema result. Tokens remain visible for
  malformed content when the completion envelope reported usable counts.
- Median and nearest-rank p95 use wall time on attempted ticks. The fake
  has canned token counts and no model inference. Start-up is outside the
  replay timer.

## Running with a local Qwen server

Use an isolated Windows machine with cached Cargo dependencies, a trusted
local CPU build of llama.cpp and an already provisioned Qwen2.5-0.5B-Instruct
Q4_K_M GGUF. Keep external networking disabled. Record the Git revision,
CPU, RAM, server build and file hashes with the result. In PowerShell,
adjust only the two local paths and start a dedicated foreground server.

```powershell
$server = 'C:\models\llama-server.exe'
$model = 'C:\models\qwen2.5-0.5b-instruct-q4_k_m.gguf'
Get-FileHash -Algorithm SHA256 -Path $server,$model
& $server --version
& $server -m $model --host 127.0.0.1 --port 8080 -ngl 0 -c 2048 -t 4 -np 1
```

Confirm CPU execution, loopback binding and readiness in the server console.
In a second PowerShell window at the workspace root, use a fresh output path.

```powershell
git rev-parse HEAD
cargo test --offline --locked -p cyberspine-localmodel --example score
if ($LASTEXITCODE) { throw 'Baseline check failed' }
$json = cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --llama
$status = $LASTEXITCODE
if (!$json) { throw 'No evidence emitted' }
$report = $json | ConvertFrom-Json
$json | Out-File -Encoding utf8 -NoClobber qwen-run.json
$report.usage
$report.benchmark
if ($status) { throw $report.abort_reason }
```

Stop the server with Ctrl+C. Expect `source` to be `llama_loopback`,
26 scored ticks and 26 attempts if each tick reaches inference. Check
`budget_pass` even if the process exits successfully. Compare the results
with the in-process fake on the same corpus.

The adapter requests native `/completion` with temperature zero, seed 42,
a JSON schema and exactly `content`, `stop`, `truncated`, `tokens_evaluated`
and `tokens_predicted`. Missing, zero or malformed counts invalidate the
completion. No credentials, redirects, proxies or external fallback are
used. The prompt states the rule, so this tests synthetic instruction
following. Real model quality, server flags and response compatibility,
token semantics with caching, Windows latency, memory, foreground impact,
logging and cancellation remain unverified. No model or server was run
for this change.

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

Use the [llama.cpp server native completion contract](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
for a single non-streaming JSON completion with a constrained grammar.
This avoids chat role templates and tool dispatch for the first experiment.
Reuse workspace serde 1.0.230 and serde_json 1.0.157 (both maintained,
MIT OR Apache-2.0, already locked) for typed serialization and strict
decoding instead of a custom JSON parser. Rust std TCP suffices for the
fixed loopback, connection-close subset. Revisit a maintained HTTP client
before supporting broader framing or transports. No new external packages.
