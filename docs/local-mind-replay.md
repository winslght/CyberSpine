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
Replay disables quiet hours and sets both budgets to ten
per minute per timeline to accommodate relative timestamps and bursts.

The caller waits up to two seconds by default (five-second ceiling).
Late results are discarded. A timed-out worker blocks further workers on
that harness until it returns. This bounds waiting but cannot forcibly stop
third-party code or guarantee cancellation inside a server. HTTP operations
share the deadline. Responses require a Content-Length and connection close,
at most 8 KiB including headers, with at most 512 bytes of model JSON.

## Future Qwen 0.5B comparison

With an independently managed, trusted llama.cpp server already listening
on 127.0.0.1:8080, explicitly enable the feature and request the model run.

```sh
cargo run --offline --locked -q -p cyberspine-localmodel --example score --features llama-http -- --llama
```

This adds `llama` to the same report. The adapter sends no credentials and
has no redirect, proxy, download or external fallback path. It requests
only content, stop and truncated fields, temperature zero, seed 42 and
64 generated tokens. The prompt specifies the rule, so this evaluates
instruction following on synthetic events. Check offline and rejection
counts before interpreting misses. Pin the checkpoint, quantization, server
version and context size. Verify offline operation, resource use, latency
and server logging on Windows before drawing conclusions. No real model
or server has been evaluated.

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
