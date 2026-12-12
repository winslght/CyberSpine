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
  Sensitive fact and a provider failure. Errors must leave loop state
  unchanged. Each successful escalation must correspond to exactly one
  brain call, with zero calls on all other ticks.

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

## Future Qwen 0.5B comparison

Keep CI offline. In a separate opt-in adapter experiment, supply a fresh
`LocalMind` implementation per case to [replay](../crates/cyberspine-cognition/tests/replay.rs).
Run the same pinned Qwen 0.5B checkpoint and quantization through local
llama.cpp and Ollama adapters. Fix the prompt, context budget, sampling,
seed where supported and timeout. Send only the validated input and prior
summary. Keep the fake brain, labels, clock, limits and scorer unchanged.
Reserve the validation case for deterministic fault injection and report
natural model errors separately on the remaining cases.

Decode strictly into the existing output contract, reject unknown fields
and tool calls, and preserve loop validation for every citation and intent.
Keep transport types outside cognition. Disable external fallback and
verify offline operation. Record aggregate counts, versions, hardware,
cold start, warm latency percentiles and resource usage on the same Windows
PC. Retain no prompts, responses or payloads. No runtime has been evaluated.

## Regression evidence

On the nine synthetic timelines, the original loop escalated six of eight
due ticks. In the recurrence case it treated the peak at 999 ms as quiet
and missed both the 1,000 ms and 5,000 ms peaks. The fixed loop escalates
all eight, with zero repeated or false escalations, two cooldown blocks,
one rejection each for schema, evidence and privacy, one simulated outage
and zero mismatches.

The [episode rule](cognition.md) keeps the last successful timestamp across
quiet intervals. It assumes source and kind identify a comparable stream.
A valid quiet observation of a different value can rearm the same peak
even after one sample. Gaps alone cannot. This heuristic and the sample
labels need further evaluation on more varied synthetic sequences.
