# ACP client spike

On 2026-12-12 the maintained [official Rust SDK 5.9.0](https://docs.rs/crate/agent-client-protocol/5.9.0)
(Apache-2.0, released Dec 11) offers Client.v1() and pins
agent-client-protocol-schema 1.25.0. [v2 remains preview](https://agentclientprotocol.com/announcements/acp-v2-preview).
Prefer the SDK for wider coverage. Neither package is in the offline Cargo
cache and index.crates.io failed DNS resolution here. An unbuildable SDK
dependency would prevent testing this spike. Use the minimal v1 subset
below with [serde_json](https://github.com/serde-rs/json) =1.0.157
(MIT OR Apache-2.0, maintained, already locked) for framing payloads and
escaping. Revisit the SDK pin with registry access before expanding the subset.

## Contract

One run owns one fresh peer. Use [Workspace::run](limb-containment.md)
with a registered root, trusted executable and arguments, approved prompt and
deadline budget. The adapter rebuilds the environment and binds the OS and
session directories. The peer retains the caller's user privileges.
No app or resident service calls this crate.

* [Transport](https://agentclientprotocol.com/protocol/v1/transports) uses
  newline-delimited UTF-8 JSON-RPC 2.0 over stdio, capped here at 1 MiB per
  frame including LF and 4 MiB total inbound. Stderr is counted and discarded,
  with overflow marked above 64 KiB. We check envelopes, response IDs,
  current session and relevant fields only. Unknown methods abort the run.
* [Initialize](https://agentclientprotocol.com/protocol/v1/initialization)
  with protocolVersion 1 and empty client capabilities. Reject other versions.
  [Create a session](https://agentclientprotocol.com/protocol/v1/session-setup)
  with an absolute cwd and empty mcpServers. Send one text prompt. Count
  session/update frames and forward only agent_message_chunk to the display
  callback as untrusted transient data.
  No authentication, resume, elicitation, filesystem or terminal service.
* For [permission requests](https://agentclientprotocol.com/protocol/v1/tool-calls),
  default to reject_once. Only an injected handler may authorize the unique
  allow_once option for that exact request. Never select persistent grants.
  Missing usable choices, ambiguous IDs or cancellation produce a cancelled
  outcome. Invalid session or envelope terminates the connection. A handler
  must independently validate the operation, parameters, expiry and user
  confirmation through resident policy. Never trust agent labels or treat a
  prior answer as approval. Handler::approve_once receives the RPC ID and
  complete params. Only a grant minted by that request is accepted. Repeated
  RPC or tool-call IDs fail closed. After a denial no further tool can be
  forwarded in that turn. Handler::forward_tool receives only the original
  authorized params after a successful reply write and interruption check.
  Tool notifications never dispatch work. There is no real executor here.
  [Permissions are advisory](https://agentclientprotocol.com/protocol/v1/security).
  A hostile agent can act under its own OS rights despite a denial.
* An atomic flag or elapsed monotonic budget stops setup. During an active
  [prompt turn](https://agentclientprotocol.com/protocol/v1/prompt-turn),
  send session/cancel without an ID, answer outstanding permissions with
  cancelled and allow 250 ms for the original prompt response. Only a matching
  cancelled stop reason confirms cancellation. A late success cannot turn a
  local cancellation into success. Idle reads poll at most every 20 ms.
  Blocking writes can prevent cooperative signalling. A failed write
  may require immediate teardown without a cancel notification. Handlers must
  return promptly since the adapter cannot preempt them.
* The watchdog tears down the Unix process group and waits for the leader.
  It polls the flag independently every 20 ms and shortens the cutoff to
  at most 250 ms after observing cancellation. Keep the flag set through
  return. Check cleanup independently of turn outcome. Escaped descendants can hold
  pipes open. The Windows Job Object draft still needs compilation and testing.
* The [session report](acp-limb-session.md) records state transitions,
  byte counts, phase, stop or failure, update and permission decision counts,
  cancel delivery/confirmation, truncation flags and cleanup. Decisions do not prove delivery or
  execution. Keep prompt, paths, IDs, payloads and peer errors out of audit.
  The resident agent must supply trusted correlation, timing and ledger writes.

## Evidence and next check

Run `cargo test -p cyberspine-acp`. Scripted transports test policy and
malformed exchanges. The stdio integration executable re-launches itself
with a cleared environment as a fake agent. Linux pipes, streaming, denial,
cancellation, timeout and process-group teardown are real. Agent work is simulated.

Separately, the installed Linux `agy acp` answered a manual initialize-only
probe with protocolVersion 1 and exited 0 after EOF. The probe used an empty
temporary home and cwd, disabled telemetry and default customizations, and
supplied no credentials. No vendor session, prompt or enforcement was tested.

Next, verify current vendor terms and CLI version. In a disposable, low-privilege
Windows workspace with process-tree isolation, repeat initialization through
the adapter, then use sanctioned login only if authorized. Open one session
and request a harmless marker file with permission required. Deny it, verify
the filesystem independently, cancel a second run during streaming and check
for remaining processes. Record redacted results including ignored denials.
Repeat on a verified DSH ACP profile and Goose. Compare codex-acp with Codex
app-server separately before choosing a path.
