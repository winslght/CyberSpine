# Offline app composition

Run from the workspace root with the dependencies cached.

```sh
cargo run --offline -q -p cyberspine-app -- --composition-demo
```

The app starts a fresh in-memory resident at a fixed time and enables one
synthetic sensor. The agent records an internal reading and a sensitive
reading. Its MCP provider audits the read before projecting the gated
snapshot. Only the internal reading should reach that snapshot.

The command checks MCP shareability and verifies that the audit chain grew
by one entry for the read. Success prints only aggregate status.

```json
{"context_facts":1,"mode":"synthetic","verified_audit_entries":3}
```

A failed check exits nonzero with a fixed error message. Both pause modes
block polling and deny snapshot reads, including reads of cached facts.

All facts are synthetic. The ledger disappears on exit. This in-process
check does not exercise MCP transport, a real client, Windows sensing,
or a Windows resident runtime.

## Single-shot coarse escalation check

`CyberSpineResident --loop-once [--sense-power]` checks the in-memory sensor
permissions before reading either cell. The current registry has no Wi-Fi
declaration, so the command reports `wifi=Unavailable(denied)`. A permitted
poll on Linux would return `Unknown(unsupported)`. When a reading is known,
the coarse connectivity input represents Wi-Fi association only. Ethernet
and internet reachability are outside this probe's scope.

The check uses unknown activity, no trusted urgency and a zero confidence
input because the probe has no candidate. `allow-escalation` means the coarse
gate passed. The one-line summary includes the rules-only wake audit and an
in-memory episode. It reports `top-brain:not-connected` and records the skipped
limb as `NotRun`. The command exits after one pass without a resident, network
request or model invocation. Native Windows runtime validation is pending.
