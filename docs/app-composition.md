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

`CyberSpineResident --loop-once [--sense-power] [--sense-wifi] [--sense-idle]`
checks explicit in-memory sensor grants before polling. Wi-Fi is association
only. On Linux an enabled Wi-Fi poll is unsupported. Without an idle reading
activity is unknown, and this probe always uses zero confidence and no trusted
urgency.

`allow-escalation` means the coarse gate passed. The one-line summary includes
the rules-only wake audit and an in-memory episode with a skipped limb. When
the gate allows and the optional provider route is configured, the probe can
send a disclosure-checked coarse brief and report an advisory result. Follow
the [cloud trial consent procedure](../tools/gate2-acceptance/README.md#云端判断验收)
before testing an outbound provider. The command exits after one pass.
Native Windows runtime validation is pending.
