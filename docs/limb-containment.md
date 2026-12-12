# ACP limb containment v1

The trusted resident caller registers a workspace with `Workspace::register`
and calls `Workspace::run` for each approved turn. The spike has no resident
wiring yet. The generic `run` function drives injected protocol transports
and offers no OS safeguards.

| Stage | Scope | Boundary |
| --- | --- | --- |
| v1 enforced on Linux | Launch | Fresh environment, absolute executable, canonical initial cwd shared with ACP |
| v1 enforced on Linux | Lifetime | Separate Unix process group, independent deadline, group kill and leader wait |
| v1 enforced on Linux | Output | Per-frame and aggregate stdout budgets, bounded stderr buffering and structured truncation markers |
| Windows implementation | Job Object | Suspended assignment, job-wide limits and tree teardown. Windows compile and runtime **UNVERIFIED** |
| Advisory only | ACP | Permission answers, cancel requests, prompt constraints and staying in the workspace after launch depend on peer cooperation |
| Later | Restricted token | Reduce privileges and test effective file and desktop access |
| Later | AppContainer | Evaluate capability and workspace ACL requirements for each executable |
| Later | Separate user | Test isolated profile, ledger ACLs and separate desktop for approval integrity |

## Launch contract

Register a trusted existing directory independently from the request. A relative
cwd resolves under that root. An absolute cwd is also accepted. Both paths must
canonicalize to UTF-8 directories. Component comparison rejects siblings with
a shared name prefix and escapes through symlinks or `..`. The same resolved
path goes to the OS and session/new. Protect directory ancestors from replacement
between validation and launch. The path check does not pin a directory handle,
prevent later chdir, restrict file access or validate the executable's trust.

Only the trusted absolute program and arguments survive reconstruction of the
Command. Keep secrets out of arguments. The complete environment allowlist is

* Unix sets a constant `PATH=/usr/bin:/bin` and copies nothing from the parent.
* Windows code copies only `SystemRoot` from the parent, failing if absent.

No profile, temp, proxy, authentication or loader variables are forwarded.
Executables requiring them can fail. Programs can still discover the profile,
read accessible files, contact services and use the network under their OS rights.

## Lifetime and output

A positive turn budget starts immediately before launch. The watchdog uses
that deadline plus the existing 250 ms ACP cancellation grace, even if a
synchronous handler blocks. A latched local cancellation flag shortens this
cutoff to 250 ms after watchdog observation (20 ms poll interval).
Every return path requests teardown, including success and unwind. Launch, OS scheduling, wait and callbacks can delay return.
On Unix the watchdog signals the entire original process group with SIGKILL
before reaping its leader. `Cleanup::Reaped` records successful group signalling
and direct-child wait. It cannot certify every descendant exited. Check cleanup
independently of the turn result. A process changing groups or sessions can
survive, retain pipe handles and strand I/O workers. Supervisor crashes on Unix
and CPU, memory, disk and network quotas are outside v1.

Stdout accepts complete JSON lines up to 1 MiB each and 4 MiB total including
line endings. Crossing either limit sets `stdout_truncated` and aborts parsing
with `Failure::OutputLimit`. Partial frames never reach handlers. The adapter
counts and discards stderr. `stderr_truncated` marks output above 64 KiB,
read error or missing completion within 50 ms of cleanup. See the
[session audit](acp-limb-session.md) for byte counts. Keep raw updates out of the
ledger. The limits cover incoming bytes, not handler allocation or work.

## Windows Job Object (compile and runtime UNVERIFIED)

Before filesystem access, environment lookup or launch, the Windows path
validates the budget. The initial policy uses 512 MiB of committed memory
across the job and eight active processes including the leader. Derivation
accepts 1–512 MiB, 1–8 processes and a positive turn of at most one hour.
The watchdog adds the same 250 ms grace as Unix. This is a wall-clock
deadline, independent of CPU consumption. Windows may refuse allocations
or additional processes when limits are reached. These provisional ceilings
need device measurements. Unix policy is unchanged.

The launcher configures an unnamed, non-inheritable job before spawning.
`CREATE_SUSPENDED` prevents the primary thread from executing child code,
including startup callbacks, until assignment succeeds. Rust Command closes
the original thread handle, so Tool Help must find a unique thread for the
child. The launcher opens it, checks the owner again and only then calls
`ResumeThread`, requiring a previous suspend count of one. Thus ordinary
child code cannot create grandchildren in the assignment gap. An incompatible
outer job, failed enumeration or failed resume aborts launch. The launcher
requests direct termination and waits on successful kill, with no uncontained
retry. A supervisor crash before assignment or a denied direct kill can
leave a suspended process outside the job. This assumes other processes
cannot interfere with setup.

Timeout, cancellation, normal teardown and Tree drop request
`TerminateJobObject` and wait for the leader. Closing the last job handle
also kills remaining members via `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
Cleanup reports the termination request and leader wait. Descendant exit
can be asynchronous. Setup errors carry only an error kind. No command
lines or environment values enter the containment audit.

Neither `JOB_OBJECT_LIMIT_BREAKAWAY_OK` nor
`JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK` is enabled. Ordinary descendants
inherit membership. A malicious same-user process may still enlist an
outside broker, interfere with accessible processes or duplicate accessible
handles and postpone last-close cleanup. The job does not restrict file,
network or desktop access.

A same-user Windows limb may read or modify the AppData database and audit
records. At compatible integrity levels it may use SendInput to click an
approval on the interactive desktop. Neither a Job Object nor ACP denial
protects that UI or the ledger. Keep untrusted limbs away from real data
and approval surfaces until OS isolation and independent approval are verified.

## Real-device verification

From the repository root on Windows, use only synthetic peers.

```powershell
cargo test --locked -p cyberspine-acp -- --ignored
```

The ignored tests run the test executable as a child and grandchild.
They read back job limits, check leaf membership and wait on live process
handles after last close, drop and timeout. An event handle forces a real
assignment error. A separate case checks normal exit and reaping. Also run
the ordinary ACP suite and investigate nested jobs, handle counts across
repetition, interrupted setup, junctions and resource pressure before
enabling resident use.

## Linux evidence

`cargo test -p cyberspine-acp` runs a local executable as a scripted peer.
It checks inherited and explicit synthetic secret removal, real temporary
directories and symlink escapes, OS and protocol cwd agreement and a flood
of valid frames plus stderr. For both explicit cancellation and timeout,
the test adopts the stalled peer's grandchild and checks for SIGKILL
with waitpid. No vendor agent is required.

## Dependency review before implementation

Offline review used the locked Cargo manifests and cached bindings. Both
packages are already in Cargo.lock, MIT OR Apache-2.0, from maintained
upstream projects (maintenance assessed from local releases only).

* Unix [rust-lang/libc](https://github.com/rust-lang/libc) 0.2.191 supplies
  killpg and signal constants. std sets the process group but Child::kill
  targets one PID. Handwritten FFI would duplicate platform definitions.
* Windows [Microsoft windows-sys](https://github.com/microsoft/windows-rs)
  0.61.2 (MIT OR Apache-2.0) is already pinned in ACP for Windows only.
  Features are `Win32_Foundation`, `Win32_Security` (creation attributes),
  `Win32_System_Diagnostics_ToolHelp`, `Win32_System_JobObjects` and
  `Win32_System_Threading`. std handles
  process creation and handle ownership but lacks job assignment. Prefer
  the same bindings as sensing-win over handwritten Win32 declarations.
