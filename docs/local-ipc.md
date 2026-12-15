# Local IPC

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
  Microsoft-maintained bindings, see windows-sensing.md) for nonblocking
  local pipes instead of hand-declared FFI. Signatures checked against
  cached Win32 System/Pipes and Storage/FileSystem modules. For session
  admission add only Win32_System_RemoteDesktop for ProcessIdToSessionId.
  Both client ID queries are already in System/Pipes. Checked the locked
  bindings offline. A PID lookup alone would miss disagreement with the
  session reported by the pipe.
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

The agent owns the existing ledger and uses the [same allowlist](mcp-stdio.md)
as direct mode for MCP stored reads. It also hosts a collector-free Ask
resident with an in-memory audit ledger. No collector or periodic retention
runs. Terminate the foreground process to stop it. SQLite recovery and stale
socket recovery run on restart. Bridges never fall back to opening a database.
A missing or unsafe token fails bridge startup. Connection and protocol failures
return unavailable for that call.

### Role matrix

| Channel | Endpoint | Credential | Rust client | Allowed methods |
|---|---|---|---|---|
| MCP | agent.sock | mcp.token | Client::open | context_snapshot, sensor_status |
| UI | ui.sock | ui.token | Client::open_ui | probe, ask |
| Legacy MCP, explicit dev mode | agent.sock | agent.token | Client::open_legacy | context_snapshot, sensor_status |

The accepted socket determines the role. A client cannot submit a role field
or use one credential on the other endpoint. The UI probe returns `"ready"`
and exercises authentication only. No confirmation, proposal, or execution
is wired. A probe grants no authority for a subsequent connection.

### Fake UI Ask

Use `Client::open_ui` and `Client::ask(query, include_context, deadline)`.
The built-in fake provider returns the fixed text `synthetic answer`. Ask
uses the resident's query gate before an optional audited snapshot and
checks the answer before release. The Ask resident has no registered
sources, so `include_context` yields an empty snapshot and
`context_used: false`. Stored MCP facts stay in `--store`. Ask outcome
rows contain only fixed audit fields with null detail, and the in-memory
Ask ledger ends with the process. The transport audit persists separately.

The Unix fake uses a synthetic unlocked session. The handler rechecks
the session epoch, pause and taint at completion. Linux pipe tests
inject those changes during provider work. The CLI has no OS session
adapter, pause control or taint configuration endpoint.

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
big-endian JSON byte count. Requests allow 1–2048 bytes and responses
1–1048576 bytes. The UTF-8 object has three common request fields.

| Field | Value |
|---|---|
| version | 1 |
| token | Array of 32 byte integers in file order |
| method | `context_snapshot`, `sensor_status`, UI-only `probe` or UI-only `ask` |

Ask also carries a required `query` (1–1024 UTF-8 bytes within the JSON
frame limit), optional `include_context` (default `false`), optional
`deadline_ms` (1–30000, default 10000), and required nonzero `request_id`.
The server rejects IDs still in its replay window of 1,024 recently
admitted Ask IDs. Ask replies include `ask_answered` with `text`,
`context_used` and `fields_dropped`, or the string `ask_denied`,
`ask_busy`, `ask_timed_out` or `unavailable`. Answers are capped at 8192
UTF-8 bytes and checked for unsafe content by the handler.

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

The client and sequential server allow three seconds per incoming frame by
default. Concurrent serving caps the unauthenticated request frame at
500 ms. `with_frame_timeout(Duration)` can lower that cap and sets the
ordinary frame budget on the client and sequential server. The server clock
starts on request read, and the client clock starts on response read after
writing. One monotonic clock spans all four length bytes and all body bytes.
Before each read, including retries after interruption, pass the remaining
budget to the transport. Unix sets the kernel read timeout. Check elapsed time again on return.
A byte arriving at or after expiry fails even if it completes the frame.
Kernel timer rounding and scheduling can delay wakeup. No late frame is
dispatched. The server drops a failed connection before recording rejection.
Writes retain a three-second per-operation limit.

`serve` and `serve_n` reserve two worker slots for each role on dual
endpoints, from frame read through response. Concurrent serving starts
with MCP priority and prefers the other endpoint after each accept,
including after a shed. When both endpoints remain ready, each gets one
of every two accept turns. Availability within an endpoint depends on its
own load and transport backlog. The Windows adapter has one pipe instance
per role. The single-endpoint legacy server queues at its four-worker limit.

The server closes accepted connections unread when their role is saturated.
`ReadServer::shed_connections(role)` exposes a cumulative, process-local
count of these closes. It carries only the endpoint role and count, and
requires no audit write per shed. Kernel-level refusals occur before this
counter. A shed client sees a transport failure. A typed `Busy` needs an
authenticated, replay-checked Ask. Reading an excess connection to issue
that reply would consume pre-auth capacity during overload. The unread
close leaves the request audit and replay guard untouched.

The fairness bound covers accept turns and the pre-auth frame clock.
Provider work, audit I/O, transport queues and OS scheduling can add time.
An unwinding connection worker releases its slot and emits
`ipc_serve_failed` with a fixed subject.
`serve_one` handles one connection at a time and checks UI first.
In that mode an Ask delays later connections while the handler waits.
The requested budget is capped at 30 seconds and starts at handler entry. Frame I/O,
resident and audit work, and scheduling can add time.
The client waits for the Ask response frame for the requested deadline
plus five seconds after writing the request.

The resident IPC server verifies the hash chain in private `ipc-audit.db`
at startup. It writes `ipc_accepted` before dispatch, `ipc_rejected` for
`deadline`, `authentication` or `invalid_request`, and `ipc_interrupted`
for response write failure. Audit failure withholds dispatch when the
acceptance row cannot be written. The actor is the
endpoint role (`ui` or `mcp`). On rejection this identifies the targeted
channel only, since a peer may be unauthenticated. Older details remain
JSON null. New details contain only `pid`, `session_id` (PID lookup),
`pipe_session_id`, `integrity_level` and `image_path_hash`. Each null field
means unknown. The Unix adapter has no existing peer PID lookup, so all
fields there are null and the Unix role token rules remain unchanged.
The last two fields are reserved for a numeric ID and a 32-byte digest.
Neither adapter collects paths, command lines or integrity levels.
No tokens, request bytes, untrusted methods or error strings are recorded.
MCP authorization is required to reach the stored application ledger's
`context_read` path. UI Ask uses its separate resident ledger. The client
drops a failed response frame and emits a payload-free
`ipc_response_rejected` event to local stderr.
The resident cannot observe a client-side timeout. Protect and monitor disk
usage of the transport ledger, which has no automatic rotation.

## Windows named pipes

The Windows launcher starts the interactive resident with the user's SID and
two fresh 32-byte role tokens provisioned over its inherited stdin pipe.
The UI discovers its current token locally. The resident owns per-user
discovery and the transport ledger. Use `cyberspine.exe --launch` or the
current tray to start it. See the [Windows handoff](../HANDOFF.md).

The [WinUI bridge](winui3-client.md) uses the UI role for read-only activity and
judgment data. GPUI also uses the resident's IPC for the current workspace review
workflow. The `--status --ipc DIR` and MCP socket commands are Unix modes.
The checks below exercise Windows session isolation and failure handling.

Use `windows::Server::bind_pipe(sid, mcp, ui, audit)` and
`windows::Client::open_pipe(role, token, verify_server)`. The server
rejects equal tokens and checks the audit chain before binding. The
endpoint determines the role. The same frame, authorization and audit
code runs on both transports.

Each local name contains the role and lower-case hex SHA-256 of
`CyberSpine/pipe/v1/`, the ASCII role, one zero byte and the raw role
token. Rotating a token changes its endpoint. This reuses workspace
sha2 0.11.3 (MIT OR Apache-2.0, RustCrypto, cached changelog records a
2026-11-30 maintenance release) to avoid storing a separate random name.
Names are enumerable. A weak token would be guessable offline. The
client limits impersonation to identification and requires a callback
to verify the connected server before sending bytes. Check the PID,
executable and session against a trusted resident with a pinned process
identity. A name or PID alone cannot establish that identity.

Each role retains one first-instance handle across exchanges, rejects
remote clients and uses a protected DACL granting the supplied SID full
access. First-instance creation fails if the name is occupied. The
DACL permits that SID to connect across sessions. At bind the server
requires its own process session. For each accepted handle it samples
GetNamedPipeClientProcessId and GetNamedPipeClientSessionId, then looks
up the client's session with ProcessIdToSessionId. Both roles require a
nonzero PID, matching pipe, process and server sessions, and the correct
endpoint token. Missing or inconsistent evidence fails closed. A valid
frame failing admission gets the same authentication rejection as a bad
token. Session ID 0 is valid when all three IDs match. The sample also
accompanies malformed frames and interrupted replies. [Process session lookup](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-processidtosessionid), [pipe client session lookup](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeclientsessionid).

**Same-user limit** — This checks the opening session. A process may
exit and its PID may be reused between queries. A pipe handle can also be
duplicated or a request relayed. Looking up an executable by PID and
hashing its path would race process exit, PID reuse and file replacement.
No executable or integrity identity is asserted. A same-user, same-session
process can still connect, obstruct service, and use any accessible role
token to read as MCP or probe as UI. Neither role proves human consent.
Keep role secrets separate. Strong isolation requires separate security
principals and corresponding token and pipe ACLs.

Both ends use byte mode and `PIPE_NOWAIT`. The listener checks both roles
every 10 ms when idle. It accepts on `ERROR_PIPE_CONNECTED`, polls again
after a successful transition to listening or `ERROR_PIPE_LISTENING`, and
disconnects an early-closing client on `ERROR_NO_DATA` from
`ConnectNamedPipe`. [ConnectNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-connectnamedpipe).

`ReadFile` preserves the raw `ERROR_NO_DATA` status for an empty pipe.
Rust's Windows `File::read` can map it to EOF before the retry loop sees it.
Empty reads and full-buffer writes sleep up to 1 ms per retry within the
remaining read or per-write budget. The client retries a busy open for up
to three seconds before sending anything. [Pipe wait modes](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-type-read-and-wait-modes), [Rust Windows error mapping](https://github.com/rust-lang/rust/blob/1.96.0/library/std/src/sys/io/error/windows.rs), [Rust Windows handle reads](https://github.com/rust-lang/rust/blob/1.96.0/library/std/src/sys/pal/windows/handle.rs).

Disconnect discards pending output, so after a response the server waits
up to three seconds for client close instead of calling an unbounded
FlushFileBuffers. Clients must close promptly after one exchange.
Close does not prove delivery. Scheduling, provider work, verification
and OS calls themselves have no hard wall-clock guarantee. [DisconnectNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-disconnectnamedpipe).

On an isolated Windows test account with cached dependencies, run from
the repository root in PowerShell with an external timeout.

```powershell
$env:CYBERSPINE_TEST_USER_SID = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
(Get-Process -Id $PID).SessionId
cargo test --offline -p cyberspine-ipc --features test-support -- --ignored --test-threads=1 --nocapture
Remove-Item Env:CYBERSPINE_TEST_USER_SID
```

Run once from the SSH session and once from a signed-in desktop. Require
three passing library tests and one passing integration test. The
synthetic tests use fresh random role tokens, which give each test process
its own pipe names. They check first-instance ownership, both roles, token
refusal, client identity in the acceptance row, an idle-read deadline on
both ends followed by a valid frame, and refusal when the expected server
session is deliberately changed. Diagnostic builds report Win32 codes,
session IDs and fixed reasons to test stderr. They omit SIDs, pipe names,
tokens and message data. A client `invalid_frame` after an intentional
refusal is expected because the server closes without a response.

Before enabling, repeat with the same test user in two actual Windows sessions
and a valid synthetic token. Require authentication rejection and no
provider read. Also validate two accounts, server substitution, remote
rejection, ACL tampering, restart, early disconnects, trickle reads,
stalled readers, large replies, idle CPU and the MCP audit/privacy cases.
