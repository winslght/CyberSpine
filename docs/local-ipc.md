# Local read IPC

## Dependency decision

Offline review of the locked sources before implementation. All external
packages below are already in Cargo.lock. No new protocol runtime.

- Reuse workspace serde and serde_json (MIT OR Apache-2.0, maintained
  releases already used for ledger and MCP data) for typed JSON instead
  of introducing a binary codec. A four-byte length lets us reject a large
  message before allocating, unlike an unbounded line reader.
- getrandom 0.4.4 (MIT OR Apache-2.0, packaged changelog 2026-12-07)
  supplies OS entropy instead of a platform-specific random device.
- libc 0.2.191 (MIT OR Apache-2.0, packaged changelog 2026-10-16)
  supplies Unix effective UID and safe open flags. Metadata alone cannot
  prevent following a token symlink during open.
- Reuse the sensing adapter's windows-sys 0.61.2 (MIT OR Apache-2.0,
  Microsoft-maintained bindings, see windows-sensing.md) for synchronous
  local pipes instead of hand-declared FFI. Signatures checked against
  cached Win32 System/Pipes and Storage/FileSystem modules.
- IPC now uses the existing workspace cyberspine-store (MIT, maintained in
  this repository) for hash-chained transport events. The agent owns an
  exclusive application database and its read provider has no transport
  audit API. A separate store avoids a second writer and avoids inventing
  a log format. Tests inspect rows with the already locked MIT rusqlite
  0.44.0, avoiding production test hooks. The cached release documents CI
  and bundled SQLite, as reviewed in [MCP stdio](mcp-stdio.md). Upstream
  activity was not checked online. No new package or runtime is needed.
- Use std monotonic time and Unix socket read timeouts. Existing libc
  supplies poll to wait for either listener without worker threads.

## Unix operation

Use a dedicated, persistent local directory under trusted ancestors. Keep it
outside source control and shared or synchronized storage. Create it once.
Run the agent in the foreground and launch bridges separately.

```sh
mkdir -m 700 "$HOME/.cyberspine-ipc"
cyberspine --agent --ipc "$HOME/.cyberspine-ipc" --store state.db --sensors sensors.json
# In the MCP host
cyberspine --mcp-stdio --ipc "$HOME/.cyberspine-ipc"
```

The resident owns the existing ledger and uses the [same allowlist](mcp-stdio.md)
as direct mode. It serves stored reads only. No collector or periodic retention
runs. Terminate the foreground process to stop it. SQLite recovery and stale
socket recovery run on restart. Bridges never fall back to opening a database.
A missing or unsafe token fails bridge startup. Connection and protocol failures
return unavailable for that call.

### Role matrix

| Channel | Endpoint | Credential | Rust client | Allowed methods |
|---|---|---|---|---|
| MCP | agent.sock | mcp.token | Client::open | context_snapshot, sensor_status |
| UI | ui.sock | ui.token | Client::open_ui | probe |
| Legacy MCP, explicit dev mode | agent.sock | agent.token | Client::open_legacy | context_snapshot, sensor_status |

The accepted socket determines the role. A client cannot submit a role field
or use one credential on the other endpoint. The UI probe returns `"ready"`
and exercises authentication only. No confirmation, proposal, or execution
is wired. A probe grants no authority for a subsequent connection.

**Legacy warning** — Replace `--ipc DIR` with `--ipc-legacy DIR` on both
commands only for old single-token development deployments. The Rust server
entry point is `Server::bind_legacy`. It exposes no UI listener. Anyone with
the old token can read as MCP. Default startup never reads or migrates
`agent.token`. Stop the old processes and restart both with `--ipc` to
provision independent credentials.

The runtime directory must belong to the effective user with mode 0700.
Only the server creates tokens, each with exclusive create, mode 0600 and
32 random bytes. Both ends reject wrong ownership, unexpected permissions,
symlinks, extra hard links and wrong length. Default bind rejects identical
role secrets. Tokens persist across restarts. For rotation or interrupted
creation, stop all processes, move the affected file to private storage,
then restart the agent and clients. Never replace a live token.

**Same-user limit** — Mode 0600 still lets unrestricted processes running
under the same UID read both files or substitute a server. Protect paths,
launcher and ledger. A limb must be confined to its own credential and socket.
OS-enforced isolation and trusted server verification are prerequisites for
real confirmation. A bearer token alone cannot establish human consent.

The server holds an exclusive advisory lock on each active token through
bind, service and cleanup. Contention returns AddrInUse. Under lock each
existing owner socket is probed. Only connection refused permits unlink.
A live listener, regular file, symlink or ambiguous error prevents takeover.
Normal drop checks each socket inode before removing it. A crash releases
locks and can leave stale sockets.

## Version 1

One exchange per byte stream. Each frame begins with a four-byte unsigned
big-endian JSON byte count. Requests allow 1–1024 bytes and responses
1–1048576 bytes. The UTF-8 object has exactly three request fields.

| Field | Value |
|---|---|
| version | 1 |
| token | Array of 32 byte integers in file order |
| method | `context_snapshot`, `sensor_status` or UI-only `probe` |

Compare all 32 bytes with accumulated XOR differences before dispatch.
Reject missing or wrong tokens, malformed requests, extensions and unknown
versions or methods by closing the stream. No request
data goes into logs. No rejected request reaches the provider.

Responses contain `version` and `result`. The latter is the string
`unavailable`, the UI result `ready`, or a one-key object holding `context_snapshot` (ContextSnapshot)
or `sensor_status` (array of SensorStatus). For MCP the server calls AgentProvider
once, leaving the payload-free context_read audit and gating there. A failed
audit withholds the view. Projection failure, oversize output or lost delivery
cannot undo a committed read. The client never retries. Both sides validate
snapshot privacy, expiry and evidence and refuse dedupe keys.

## Deadlines and audit

Both sides allow three seconds per incoming frame by default. The server
starts on request read after accept and the client starts on response read
after writing. `with_frame_timeout(Duration)` overrides the budget on each
side. One monotonic clock spans all four length bytes and all body bytes.
Before each read, including retries after interruption, set the kernel
timeout to the remaining budget. Check elapsed time again on return.
A byte arriving at or after expiry fails even if it completes the frame.
Kernel timer rounding and scheduling can delay wakeup. No late frame is
dispatched. The server drops a failed connection before recording rejection,
then accepts the next request. It polls both sockets, preferring UI when
both are ready. This bounds a single slow sender's impact on request intake.
It does not bound queueing, connect, provider work, audit latency, floods or
total response write time. Writes retain a three-second per-operation limit.

The resident IPC server verifies the hash chain in private `ipc-audit.db`
at startup. It writes `ipc_accepted` before dispatch, `ipc_rejected` for
`deadline`, `authentication` or `invalid_request`, and `ipc_interrupted`
for response write failure. Audit failure stops service. The actor is the
endpoint role (`ui` or `mcp`). On rejection this identifies the targeted
channel only, since a peer may be unauthenticated. Details are JSON null.
No tokens, request bytes, untrusted methods or error strings are recorded.
Only successful MCP authorization can reach the separate application
ledger's existing `context_read` path. The client drops a failed response
frame and emits a payload-free `ipc_response_rejected` event to local stderr.
The resident cannot observe a client-side timeout. Protect and monitor disk
usage of the transport ledger, which has no automatic rotation.

## Windows design and validation gap

The cfg(windows) adapter is uncompiled and unverified here. The CLI stays
disabled on Windows. The pipe listener uses a single first instance, byte
mode, remote rejection and a protected DACL granting only the supplied
interactive user SID. It retains the handle across disconnects. The client
limits impersonation to identification and requires a verification callback
before sending an authenticated request. The legacy pipe adapter fails
closed on frame reads until cancellable deadlines exist.

Before enabling, derive the SID from the trusted process token, provision
distinct UI and MCP tokens under LocalAppData, implement and test
per-role pipe and token DACLs with appropriately isolated identities,
reject reparse points and check owner and DACL on reopen.
Implement the callback to verify the pipe server PID, executable and session
against the trusted resident. A predictable pipe name alone cannot authenticate
the server. Add cancellation and real I/O deadlines for synchronous stalls,
including read, write and flush timeouts. Validate on Windows with two accounts,
pipe squatting, remote rejection, competing agents, early disconnects, ACL tampering,
restart and the full MCP audit and privacy tests.
