# Portable sensor event coalescing

`cyberspine_sensing::coalescing::Coalescer` accepts the existing borrowed
`Fact` type. It is opt-in and does not change collection or focus summaries.
This checkout has no separate raw title-class event type. The coalescer
adds no text, collects no titles and does no redaction. Feed it only facts
already approved for collection. Core validation checks structure, not
the privacy of JSON fields. Keep distinct trust domains in separate instances.

## Time and state

Construct with `new(window_ms, max_keys, max_queue)`. Inject nondecreasing
millisecond readings into `push(now, &fact)` and `advance(now)`. The clock
is independent of observation timestamps. Windows start at multiples of the
positive width, including for negative readings. With width 10, a sample
at 9 belongs to [0, 10) and a sample at 10 closes that window before entering
[10, 20). No timers run internally. Advance during quiet periods and call
`pop()` to drain ready emissions in FIFO order. Skipping empty windows costs
one scan. A backward reading returns `ClockRegressed` without mutation.

Each (source, kind) pair has one candidate per window. Use distinct kinds
for independent metrics from one source. The last arrival wins, including
its original ID, times, privacy, availability, dedupe key and payload.
At close, compare availability, privacy, dedupe key and JSON payload with
the last queued state. Equal states produce no output, even after a transient
change within the window. New IDs or times alone do not refresh a state.
A missing event says nothing about availability. Consumers must still
check expiry. This lossy stream cannot reconstruct exact focus durations
or serve as a heartbeat.

## Bounds and loss

- Both capacities must be in 1 through 4096. Invalid settings return
  `InvalidConfig`. Lookup and window close are linear in tracked keys.
  At most two facts per tracked key and one per ready slot are retained.
  Drop the instance on disable or session end to discard retained state.
- Before copying, reject JSON deeper than 32 edges or a fact costing over
  16,384 units with `FactTooLarge`. Charge one unit per UTF-8 byte in
  fact strings, JSON keys and string values, plus 32 per JSON value.
  This bounds input complexity and does not measure allocator overhead.
  Core validation failures return `InvalidFact`. Rejection leaves time,
  counts and buffers unchanged.
- Touches follow input order, including ties. A new key at capacity evicts
  the least recently touched key and forgets its history. Closing visits
  keys from oldest to newest touch. A full FIFO drops the incoming emission
  and forgets that key so an identical retry can succeed.
- `Emission.suppressed` counts earlier samples replaced in that window.
  `counts().suppressed` includes these replacements and final candidates
  matching the prior state. Separate totals count evictions, pending
  candidates lost to eviction and emissions lost to queue overflow.
  All counts saturate at the maximum u64 and carry no payload.

Real WinEventHook delivery, Windows performance and integration with sensor
lifecycle controls remain unverified. There is no Windows adapter change.
