# Does admission history help power hypotheses?

On 11 synthetic decisions, adding gated history recovered two signals and
introduced three false alarms. With equal cost per error the count rose from
three to four. **Admission frequency alone is a poor proxy for instability.**
These deliberately paired cases measure a fake rule's bias. They give no
estimate of actual user prevalence or model accuracy.

| Input | True flags / 4 signals | Missed signals | False flags / 7 quiet cases | Actual escalations |
| --- | ---: | ---: | ---: | ---: |
| Live only | 1 | 3 | 0 | 0 |
| Live + gated history | 3 | 1 | 3 | 0 |

A flag is a validated advisory hypothesis. A false flag is the proxy for a
false escalation. Actual false escalations were zero in both arms because
reflection forbids escalation. A miss means no hypothesis on a due case.

## Reproduce

```sh
cargo test --offline -p cyberspine-agent history::replay -- --nocapture
```

Each row starts a fresh resident with synthetic power facts at 1 ms, 2 ms,
and so on. Prior readings expire after 60 seconds. One live reading arrives
at decision time, online except in “live outage”. The scorer marks review
due for a current offline reading or at least three offline samples in the
preceding 90 seconds, including the lower boundary. Samples need not be
distinct outages. Only the scorer sees past values.

The resident passes its audited Internal projection to a fake HistoricalMind.
The baseline runs the same fake through cognition reflection on a copy of
that exact live snapshot with empty history. The fake flags current offline
power or at least three recent prior admissions of any value. It excludes
the current admission, weights summaries by count and uses their displayed
fold time. Parsing display text is confined to the test.

| Case | Decision ms | Recent offline samples | Recent admissions counted | Due | Live flag | Gated flag |
| --- | ---: | ---: | ---: | --- | --- | --- |
| quiet | 70001 | 0 | 0 | false | false | false |
| live outage | 70001 | 0 | 0 | true | true | true |
| two readings | 70001 | 2 | 2 | false | false | false |
| recent outages | 90001 | 3 | 3 | true | false | true |
| repeated benign | 90001 | 0 | 3 | false | false | true |
| outside window | 90002 | 2 | 2 | false | false | false |
| folded outages | 70001 | 8 | 8 | true | false | true |
| folded benign | 70001 | 0 | 8 | false | false | true |
| stale fold | 110001 | 0 | 8 | false | false | true |
| expired fold | 300001 | 0 | 0 | false | false | false |
| denied fold | 70001 | 8 | 0 | true | false | false |

The recent and repeated benign cases have identical admission metadata.
The same ambiguity survives folding eight readings at 30,008 ms. At
110,001 ms that summary is only 79,993 ms old even though every original
is older than 90 seconds. It creates the third false flag. The summary
expires at 300,001 ms. Blocking the summary kind in the disclosure gate
hides a real burst in the denied case, accounting for the remaining miss.

The replay checks these rows and aggregate errors on every run. A separate
test rejects escalation with a valid live citation, direct execution
intent, and mixed citations containing a history label or expired ID.
No model, top brain, network, user data or executor participates.
