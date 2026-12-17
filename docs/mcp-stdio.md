# Read-only MCP over stdio

## Connect to the resident on Unix

Use `CyberSpineResident --mcp-stdio --ipc DIR` with the [private directory and
resident launch command](local-ipc.md). The bridge opens only the token
and local socket. Both stdio revisions use the same audited read path.

## Serve stored agent state directly

```sh
CyberSpineResident --mcp-stdio --store state.db --sensors sensors.json
```

Use an existing CyberSpine ledger and an owner-controlled JSON array of
enabled `SensorDescriptor` values. For example, a power descriptor could be

```json
[{
  "id": "power",
  "display_name": "Power",
  "capabilities": ["power"],
  "collected_fields": ["online"],
  "never_collected_fields": ["title"],
  "privacy": "internal",
  "event_driven": false
}]
```

List only sources authorized for this session. Omit disabled sources.
Unknown fields (including an extra `enabled` flag), duplicate IDs and
restricted descriptors cause startup to fail. The MCP caller cannot supply
or change this configuration through tool arguments. Use a trusted launcher
and client. There is no caller authentication in this mode.

One agent owns the database exclusively until stdin closes. Opening it
runs normal migrations, audit verification and retention. The tools only
read context, but the ledger must be writable for audit. No collector runs.
Here `enabled` means authorized for stored reads. Each call checks live
heads against the descriptors and privacy ceiling. Expired or hidden heads
contribute no facts and yield `temporarily_unavailable` when no other
eligible reading exists for that source. An explicit live `unavailable`
reading stays unavailable. No older observation replaces an expired head.


## Resident availability

`resident_status` is callable by name with empty arguments and never appears
in `tools/list`, even with an opted-in provider. Opt-in is local to the host.
The stdio example in `cyberspine-agent` uses a synthetic unlocked session.
Neither the stored-state nor the IPC bridge supplies a trusted session.

An opted-in host supplies a fresh session observation for each call. The
agent audits the attempt before projection, including denied reads. Only
an unlocked, running or paused resident outside recovery can return
`{"availability":"available"}` with `isError: false`. Quiet hours do not
change this result. No counters, revisions, timestamps, session identifiers
or other health fields are returned.

Locked or unknown sessions, recovery, other ineligible states, absent
opt-in and failed audit writes all return the same tool result with
`isError: true` and only `{"availability":"unavailable"}` in both text and
structured content. No opt-in means no provider read. Nonempty arguments
are rejected before checking opt-in.

**Residual disclosure.** A limb can poll the availability bit and use its
own clock to infer possible lock or unlock times. A refusal never identifies
the cause. Equal result bytes do not guarantee equal latency. An opted-in
read can incur ledger I/O that an opted-out call skips. Local audit records
also reflect attempts. This contract covers MCP responses, not constant-time
execution or protection against direct access to the ledger.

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

- The app tests reuse the workspace store and its existing MIT rusqlite
  0.44.0 for inspecting audit rows and simulating failed writes. The cached
  package documents CI and bundled SQLite 3.55.0. Upstream activity was
  not checked offline. This avoids adding test hooks to the production store.

## Reproduction and findings

Run `cargo test -p cyberspine-app --test stdio` to launch the real
`CyberSpineResident --mcp-stdio` process for both revisions. The test client sends
newline-delimited JSON-RPC over pipes with empty client capabilities.

| Revision | Observed on Linux x86-64 with rmcp 3.13.0 |
| --- | --- |
| 2025-11-25 | `initialize` returned the requested revision. After `notifications/initialized`, tool calls returned results without `resultType`. |
| 2026-07-28 | `server/discover` advertised this revision. Requests carried version, client info and capabilities in `params._meta`. No initialize handshake. Tool results included `resultType: "complete"`. |

Both listed exactly `context_snapshot` and `sensor_status` with read-only
hints and closed, empty object input schemas. Both rejected unknown tools
and additional arguments and exited on stdin EOF. With no agent connected,
both calls return `isError: true` and `{"availability":"unavailable"}`.
The bare command never falls back to `--context-demo`.

The same tests run both revisions with a seeded temporary ledger and
allowlist, check the entire wire response for hidden data, and verify the
two audit entries after EOF. Failure tests cover invalid configuration,
malformed ledger content and rejected audit writes.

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
process. A read takes the ledger lock, commits a payload-free `context_read`
audit record with the tool name, then projects current state. The
[disclosure gate](disclosure-gate.md) removes blocked kinds with their
entire facts and audits affected snapshots before release. Projection
failures are audited too. Losing the agent or failing to write audit yields
unavailable. The record tracks provider access even if the bridge later
rejects a view that expired in transit.

`CyberSpineResident --agent` polls an empty registry once, reads both views, verifies
the in-memory audit chain, prints counts and exits. It collects no OS data.
This in-memory smoke command is separate from the persistent Windows desktop
resident, which has [tray and collection controls](winui3-client.md). The
Windows desktop client uses named pipes. The MCP resident-socket command
above is for Unix.
