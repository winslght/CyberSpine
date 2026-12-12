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
