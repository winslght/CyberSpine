# M0 read-only stdio spike

## Dependency decision

- Pin [official rmcp 3.13.0](https://docs.rs/crate/rmcp/3.13.0) for server
  dispatch, protocol negotiation and stdio framing. Its packaged changelog
  records a 2026-12-09 release. Cargo declares Apache-2.0. The packaged
  LICENSE retains MIT for contributions pending relicensing. Preserve both
  and applicable notices when distributing. The alternative is a separate
  rust-mcp-sdk spike if blocked.
- [Tokio 1](https://github.com/tokio-rs/tokio) is the maintained MIT runtime
  already required by rmcp. Use its current-thread runtime to drive stdio.
  A future app-owned runtime could drive the adapter instead.
- Reuse workspace serde_json for wire values and contract tests.

## Reproduction and findings

Run `cargo test -p cyberspine-app --test stdio` to launch the real
`cyberspine --mcp-stdio` process once per revision. The test client sends
newline-delimited JSON-RPC over pipes with empty client capabilities.

| Revision | Observed on Linux x86-64 with rmcp 3.13.0 |
| --- | --- |
| 2025-11-25 | `initialize` returned the requested revision. After `notifications/initialized`, tool calls returned results without `resultType`. |
| 2026-07-28 | `server/discover` advertised this revision. Requests carried version, client info and capabilities in `params._meta`. No initialize handshake. Tool results included `resultType: "complete"`. |

Both listed exactly `context_snapshot` and `sensor_status` with read-only
hints and closed, empty object input schemas. Both rejected unknown tools
and additional arguments and exited on stdin EOF. With no agent connected,
both calls return `isError: true` and `{"availability":"unavailable"}`.
The CLI holds no machine state and never falls back to `--context-demo`.

Run `cargo test -p cyberspine-mcp` for injected successful reads and
rejection of unsafe snapshots before creating text and structured content.
The provider must supply authorized, redacted data. Labels and evidence
checks cannot detect private content mislabeled as public.

This tests a raw client and the read-only subset. No external host, Windows
session, cancellation or elicitation was tested. Reads require no prompting.
Future proposals must use native confirmation if elicitation is unavailable
and fail closed if confirmation cannot be obtained.

## In-process provider

`cyberspine-agent` implements `Provider` for an agent-owned read handle.
`Agent::provider()` gives the caller access to both views within the trusted
process. A read takes the ledger lock, projects current state and commits a
payload-free `context_read` audit record with the tool name before returning
the view. Losing the agent or failing to write audit yields unavailable.
The record tracks provider access even if the bridge later rejects a view
that expired in transit.

`cyberspine --agent` polls an empty registry once, reads both views, verifies
the in-memory audit chain, prints counts and exits. It collects no OS data.
The separate stdio role stays disconnected until authenticated IPC can route
requests to a single resident owner. A persistent loop also needs a session
lifecycle, tray controls for consent and shutdown, and scheduled retention.
