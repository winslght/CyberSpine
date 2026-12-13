# Single-turn ACP limb sessions

A trusted caller registers a workspace and passes one approved turn to
`Workspace::run`. This is the only process-backed entry point. The free
`run` function accepts an injected protocol transport for tests. Neither
function makes a policy decision or writes a resident ledger.

## Lifecycle and audit

`Report::audit()` returns up to five ordered state changes.
`Report::state()` returns the final one.

| State | Entry condition |
| --- | --- |
| Starting | Transport established, beginning ACP initialization |
| Ready | Valid session ID received from session/new |
| Busy | Prompt write completed |
| Closing | Exchange returned, teardown about to run |
| Closed | Valid stop response and successful cleanup |
| Failed(reason) | Exchange, deadline or cleanup failure |

Starting, Ready and Busy can each go directly to Closing on error. Both
terminal states absorb further transitions. Explicit teardown and the drop
fallback share the same watchdog result, including failures. Cleanup failure
overrides a successful stop. For two failures the exchange reason remains
available alongside the separate cleanup status. Local cancellation yields
`Failed(Cancelled)` even when acknowledged. A peer-initiated cancelled stop
is a valid protocol response. Closed alone says nothing about task success.

Unexpected EOF before a final response yields `Failed(Transport)`. The
adapter cannot distinguish a crash from a closed pipe. A partial line can
instead fail protocol validation. No automatic retry or session reuse occurs.
Preflight and spawn errors return an I/O error before the lifecycle starts.
Do not log raw I/O errors. Unwind invokes teardown but cannot return a report.

`Report::events()` records permission requests, grants or denials, local
cancellation requests (including timeout), successful cancel writes, confirmed
cancellation and the termination result in order. A grant records a decision
even if writing the reply fails. A late end_turn cannot confirm cancellation.
Events contain only local enums. Report metadata includes byte counts,
truncation flags, phase, permission and update counts, cancellation and
cleanup. Keep paths, identifiers, prompts, diagnostics and transient handler
data out of audit. The resident caller owns correlation and persistence.

Call `Report::receipt(LimbKind::Codex)` or `Report::receipt(LimbKind::Agy)`
with the limb kind from trusted configuration. The returned
`OutcomeReceipt` contains the limb, outcome code, a monotonic duration
bucket (<1s, 1s to <10s, 10s to <60s, or ≥60s) and the UTC epoch hour at
finalization. The UTC hour is absent if the clock predates the epoch.
Its display form is one ASCII sentence of at most 120 bytes with no
trailing newline or payload fields.

`Completed` requires a validated ACP `end_turn` and successful cleanup.
It confirms protocol turn completion. The resident caller owns verification
of any external task effects. Disconnects and invalid protocol responses
yield `Unknown`. A refusal, ACP limit stop, or explicit adapter failure
yields `Failed`. Deadline stops yield `Timeout`, and local and peer
cancellations yield `Cancelled`. Preflight and spawn errors return before
a session report exists.

## Containment contract

* Rebuild the command from a trusted absolute executable and arguments.
  Clear the environment, setting only fixed PATH on Unix or SystemRoot on
  Windows. Canonicalize the requested directory under the registered root
  and give the same path to the OS and session/new.
* Use one monotonic deadline from before spawn. During a prompt allow up to
  250 ms for cancellation. An independent watchdog terminates the original
  process group and waits for the leader on Unix, including on timeout.
  The watchdog polls for early cancellation even during blocked writes or
  callbacks. The grace interval bounds when termination is requested.
  Synchronous callbacks can delay return.
* Accept at most 1 MiB per stdout frame and 4 MiB total, including LF.
  Count bytes through the last frame consumed by the driver, including the
  one-byte overflow probe. Reject the whole offending frame. Bytes queued
  after the final response are outside the count.
* Drain stderr into an 8 KiB scratch buffer and discard it. More than
  64 KiB sets the truncation flag without invalidating a valid response.
  A read error or missing drain result within 50 ms of cleanup also sets
  that flag. Check `stderr_complete` before using the count. An absent
  result leaves zero bytes reported.

The [containment limits](limb-containment.md) still apply. Cwd checks do
not pin directories or restrict later file access. The peer keeps user
privileges and network access. Escaped descendants can survive and hold
pipes open. **Windows Job Object behavior remains unverified**, including
assignment, resume, nested jobs and descendant termination.

## Local verification

Run `cargo test -p cyberspine-acp`. The stdio executable relaunches itself
as a fake peer. Tests cover synthetic environment markers, directory
escapes, normal and cancelled turns, a crash after one update, output
overflow and timeout. Linux checks the adopted grandchild's SIGKILL status.
Unit tests exercise repeated teardown and absorbing states. No vendor agent,
credentials, model, network service or new dependency is required.
