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
return unavailable for that call. Rust callers use `Client::open(dir)` and
the `cyberspine_mcp::Provider` methods. A future UI needs its own audit actor
before using this provider, which currently records `mcp`.

The runtime directory must belong to the effective user with mode 0700.
Only the server creates `agent.token`, using exclusive create, mode 0600 and
32 random bytes. Both ends reject wrong ownership, unexpected permissions,
symlinks, extra hard links and wrong length. The token persists across
restarts. To recover from interrupted creation or rotate a token, stop all
processes, move the old file into private storage and restart the agent,
then the clients. Never replace a live token. Processes running as the
same user are trusted. They can read the bearer token and impersonate either
endpoint. Protect the launcher, paths, configuration and ledger accordingly.

The server holds an exclusive advisory file lock on the token across bind,
service and cleanup. Contention returns AddrInUse. Under that lock, an
existing owner socket at the reserved name `agent.sock` is probed. Only
connection refused permits unlink. A live listener, regular file, symlink
or ambiguous error prevents takeover. Normal drop checks the socket inode
before removing it. A crash releases the lock and can leave the socket.

## Version 1

One exchange per byte stream. Each frame begins with a four-byte unsigned
big-endian JSON byte count. Requests allow 1–1024 bytes and responses
1–1048576 bytes. The UTF-8 object has exactly three request fields.

| Field | Value |
|---|---|
| version | 1 |
| token | Array of 32 byte integers in file order |
| method | `context_snapshot` or `sensor_status` |

Compare all 32 bytes with accumulated XOR differences before dispatch.
Reject missing or wrong tokens, malformed requests, extensions and unknown
versions or methods by closing with a generic stderr message. No request
data goes into logs. No rejected request reaches the provider.

Responses contain `version` and `result`. The latter is the string
`unavailable` or a one-key object holding `context_snapshot` (ContextSnapshot)
or `sensor_status` (array of SensorStatus). The server calls AgentProvider
once, leaving the payload-free context_read audit and gating there. A failed
audit withholds the view. Projection failure, oversize output or lost delivery
cannot undo a committed read. The client never retries. Both sides validate
snapshot privacy, expiry and evidence and refuse dedupe keys.

The server handles one connection at a time. Unix read and write timeouts
are three seconds per blocking operation. Slow trickles or a full connect
queue can still stall service. These are local trusted clients.

## Windows design and validation gap

The cfg(windows) adapter is uncompiled and unverified here. The CLI stays
disabled on Windows. The pipe listener uses a single first instance, byte
mode, remote rejection and a protected DACL granting only the supplied
interactive user SID. It retains the handle across disconnects. The client
limits impersonation to identification and requires a verification callback
before sending the same authenticated request.

Before enabling, derive the SID from the trusted process token, provision
the 32-byte token under per-user LocalAppData with a protected user-only
DACL at creation, reject reparse points and check owner and DACL on reopen.
Implement the callback to check the pipe server process identity and session
against the trusted resident. A predictable pipe name alone cannot authenticate
the server. Add cancellation and real I/O deadlines for synchronous stalls,
including flush. Validate on Windows with two accounts, pipe squatting,
remote rejection, competing agents, early disconnects, ACL tampering,
restart and the full MCP audit and privacy tests.
