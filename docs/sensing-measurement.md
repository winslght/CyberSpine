# Session measurements

`cyberspine_sensing::measurement::MeasurementLedger` is an in-memory
accounting helper. It starts with 32 disabled slots. Assign each trusted
collector a stable slot in 0..32 outside the ledger. Never derive the slot
from a fact, name, or payload. Keep the mapping local and out of reports.
An out-of-range enable or disable returns `SourceLimit` without evicting or
combining sources. `source_mut` returns `None` for disabled or invalid slots.

Enable a slot before use. Repeated enable preserves its measurements.
When disabling, the caller must stop collection and discard any associated
coalescer. Disabling clears the ledger row. Unused, disabled and enabled
but unmeasured slots all project to the same zeros. An actual empty poll
still costs time and contributes a bucket count. Silence implies nothing
about activity or availability.

## Event accounting

For direct reporting call `row.events.record(outcome)` once per resolved
event. For a [coalescer](sensing-coalescing.md) dedicated to one collector
and session, replace the snapshot with `row.events = coalescer.event_counts()`.
Repeated snapshots do not double count. Use one method per slot. A shared
coalescer reports totals across its keys and cannot separate collectors.

- Emission means enqueue, counted once even before the consumer pops.
- Coalesced counts sum same-window replacements and unchanged final states.
- Drops sum pending candidates evicted and incoming emissions refused by
  a full queue. Evicting idle history loses no event.
- `seen()` sums emitted, coalesced and dropped. It excludes rejected input
  and unresolved candidates. Advance through the final window boundary
  before comparing this total with the number of accepted samples.

All counters and sums saturate at u64::MAX. At saturation the equality
uses saturating addition. Treat saturated measurements as lower bounds.

## Polls and report bounds

Call `row.record_poll(duration)` once per completed poll with an externally
measured duration. The six buckets start at 0, 100, 500, 1000, 5000 and
10000 microseconds, inclusive. The last bucket is open-ended. Sum bucket
counts with saturating addition for the number of polls. The independent
`poll_ns` total includes every duration without rounding to microseconds.

Updates allocate nothing. The fixed summary copies 32 rows of 12 u64
values (3072 bytes), with no variable data or source identifiers. Compact
serde_json output is tested at maximal counts against a 12 KiB limit.
Serialization is optional and separate from accounting.

No collector is wired here. A later controlled Windows run needs a measured
session interval, poll counts, total poll time and independent CPU readings.
For serial polls, divide total poll nanoseconds by session nanoseconds to
estimate the fraction of elapsed time spent polling. Overlapping polls can
double count time, and elapsed time includes waiting. These fixtures make
no claim about device occupancy or CPU use.
