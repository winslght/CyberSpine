# Coarse activity episodes

`cyberspine_sensing::activity::summarize_activity` folds caller-supplied
active, idle, locked, and unknown states over a half-open time window. Each
transition has a start and an exclusive confirmed coverage endpoint, in
milliseconds on the same clock. Use coverage supported by the source. The
[change-only coalescer](sensing-coalescing.md) provides no freshness signal
during silence.

Supply transitions in nondecreasing order, with starts within the window or
at its end. A newer transition supersedes prior coverage, and the last input
at a shared timestamp takes effect there. Uncovered time at the beginning,
between transitions, and at the end is unknown. Explicit unknown and
uncovered time merge when adjacent. Each output episode has positive duration
and carries only its state and duration bucket.

| Bucket | Duration |
| --- | --- |
| `under_minute` | Less than 1 minute |
| `one_to_five_minutes` | At least 1 minute and less than 5 minutes |
| `five_to_thirty_minutes` | At least 5 minutes and less than 30 minutes |
| `thirty_minutes_or_more` | At least 30 minutes |

The fold retains up to the caller's cap of most recent episodes in time order.
`dropped_episodes` counts completed episodes omitted from that list, including
all episodes when the cap is zero. `transition_count` counts boundaries
between episodes across the whole window, including entry to and exit from
unknown spans. The summary has no timestamps or sensor payloads.

The fold is portable and leaves collection to the resident. Real Windows
transition delivery and coverage remain unverified.
