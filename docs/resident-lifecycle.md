# Resident lifecycle

> This page documents portable lifecycle and resident scheduling. See the [WinUI client guide](winui3-client.md) for the interactive activity, judgment and workspace review paths.

`cyberspine-resident` is a std-only state machine for the agent host.
A separate crate lets Linux tests cover lifecycle decisions without importing
collectors, storage, protocols or model providers. The existing sensing registry
still owns the collectors. The lifecycle requires no persistence format change.

## State and admission

```text
Starting -- first launch or verified running --> Running
Starting -- verified pause -------------------> Paused(saved mode)
Running  -- Pause(mode) ----------------------> Paused(sensing | full)
Paused   -- Pause(mode) ----------------------> Paused(new mode)
Paused   -- Resume ---------------------------> Running
Starting / Running / Paused -- fault ---------> Paused(full, recovery latched)
Paused(full, recovery latched) -- acknowledge -> Paused(full)
Starting / Running / Paused -- Shutdown ------> Draining
Draining -- DrainProgress(remaining > 0) -----> Draining
Draining -- DrainProgress(0) -----------------> Stopped
```

The host supplies a fresh clock with every command, including a Tick before
each admission decision. Queries reflect the most recent command. Only Running
permits collection. Sensing pause retains an idle budget for already gated data. The controller
blocks cognition in both pause modes.
Full pause, startup, draining and stopped give both work budgets zero.
The host closes admission before counting outstanding work, finishes or
cancels bounded operations and includes audit writes in the count. Only the
host can attest that the count reached zero. Stopped is terminal.

An unknown or corrupt startup record, invalid offset, or decreasing Unix
timestamp emits a typed RecoveryEvent and latches full pause. Acknowledgement
requires valid time at or beyond the high-water mark. Resume is a separate
command. Source disable and shutdown remain available during recovery. A
fault during drain still emits an event and allows drain completion without
reopening the resident.

## Restart matrix

| Input | Decision |
|---|---|
| Ledger and cooldown records | Retain. Policy still checks scope and deadlines. |
| Pending approval before expiry | Require fresh review and normal policy checks. Never execute on restart. |
| Pending approval at or past expiry, or during recovery | Expire. |
| In-flight top-brain plan | Expire. Never replay. |
| Verified lifecycle | Restore pause and compare time against the saved high-water mark. |
| Unknown, missing unexpectedly, unreadable or invalid lifecycle | Report Unknown or Corrupt and require recovery. |
| Source settings | Start with all sources off. Reapply only validated choices. |

The host owns persistence and verification. Reserve FirstLaunch for a known
new installation. Persist unresolved faults as requiring recovery and map
interrupted shutdown conservatively to full pause. Classify restart items
before acknowledging recovery and discard expired work. The classifier
returns decisions only. It cannot authorize actions or mutate the ledger.

## Source status

SetEnabled registers a typed source. Before every poll or subscription the
host must check may_collect and stop active collectors on disable or pause.
Snapshots show configured on/off, independent of global pause, with exactly
a source ID, enabled bit, health kind and last-change Unix milliseconds.
Health reports are accepted only while admitted. Enabling resets health to
temporarily unavailable. Disabling sets unavailable and uses the high-water
time during rollback. Repeated identical reports preserve the timestamp.
There is no free-text ID, error string or observation payload.

## Quiet hours and budgets

QuietHours takes distinct local minutes in 0 through 1439. The start is
inclusive and the end exclusive. A later start wraps over midnight. Pass
None to disable the schedule deliberately. Treat invalid saved settings as
corrupt. The caller supplies the actual signed offset in minutes east of UTC
on each sample, including daylight-saving changes. Zero must be explicit.
Use `Clock::sample` with a `LocalOffsetProvider` for each command. A missing
offset suppresses ordinary wakes and blocks settings changes until a known
sample arrives. The Windows stub always returns unknown. Malformed offsets
still trigger recovery. Rollback compares absolute time, so both occurrences
of a repeated local minute receive the same decision. Skipped minutes generate
no catch-up transition. A forward clock jump cannot be distinguished from
elapsed time using these inputs alone.

The controller combines its independent host window with the settings window.
Settings v2 uses local minutes. V1 retains UTC semantics and exports as v1.
Switching bases requires explicit import and runtime consent because future
offsets can expose previously quiet minutes. V0 has no endpoints and inherits
the fresh v2 defaults.

For 22:00–07:00 at UTC+8, quiet begins at 14:00 UTC and ends at 23:00 UTC.
Quiet hours, fan noise or battery power each suppress local-model bursts.
The supplied idle tick allowance and source settings stay unchanged. The
host should also consult quiet() before proactive interruptions. Budgets
are duration limits per tick and burst. No model, timer or power API runs here.

## In-process controller

`cyberspine-agent` adds a path dependency on `cyberspine-resident` for lifecycle
and source decisions. It is a workspace crate maintained and tested on
this branch, with only std dependencies. Putting the controller in resident
would pull the agent's ledger and provider dependencies into portable policy
and risk a reverse dependency. Duplicating policy would split enforcement.

```text
host Clock + command -> ResidentController -> Resident (state, quiet, grants)
trusted SourceId + pushed fact  ─┐
enabled registry poll + batch   ─┴-> source binding + may_collect
                                      -> Agent descriptor and freshness checks
                                         -> in-memory ledger -> SensoryGate
                                            -> CognitionLoop -> local mind
                                               -> eligible question -> top brain
rejected fact -> AuditSink (in memory)
```

| Controller state | Poll and accept bound, enabled sources | Call providers | Exit |
|---|---|---|---|
| Starting | No | No | First launch via start |
| Running outside quiet hours | Yes | On tick, subject to cognition gates | Pause, fault, stop or quiet entry |
| Running during quiet hours | Yes | No | Schedule end, pause, fault or stop |
| Paused, sensing or full | No | No | Resume or stop |
| Paused with recovery latched | No | No | Acknowledge then resume, or stop |
| Draining / Stopped | No | No | Drain to zero / terminal |

Every operation that checks time uses the caller's Clock. Quiet hours are an
overlay, recomputed even on skipped ticks. Leaving quiet hours cannot resume
a paused host. Skipped ticks return None and queue nothing. Calls are
synchronous under exclusive controller access, so stop can finish the drain
immediately. Repeated start and stop leave the lifecycle intact.

Register each trusted source once, initially disabled. Enabling updates the
resident grant and agent registry. Disable stops polling, clears current
readings for that source and resets cognition to discard derived summaries.
Push adapters must stop upstream collection on pause or disable. Late pushes
and mismatched source claims are rejected. Each policy or descriptor rejection
emits the existing audit inputs (injected milliseconds, agent, fact_dropped,
sensor, null). No fact ID, source string, payload or diagnostic crosses that
boundary. The Vec sink is for in-memory use. Accepted facts retain the agent's
normal ledger audit. No IPC or application entry point uses this controller yet.

### Desktop wake decisions

With Windows desktop sensing opted in, the resident passes each completed
desktop poll batch to cognition's deterministic WakeGate. The gate uses the
current idle bucket and the presence of a newly admitted foreground event.
It carries the idle sample across uninterrupted polling and drops it on
collection gaps or idle disable. Empty batches advance the gate's dwell timer.
Paused residents and locked or unknown sessions remain quiet. Missing idle
evidence is quiet, including foreground-only opt-in.

The resident's local desktop status holds one decision, a fixed reason code
and the current number of pending escalation intents. The count comes from
the in-memory outbox and is zero when it is empty. The status carries no
observation payload or intent age. A drain removes all queued intents.
Pause, stop, lock and unknown session also clear the queue. Resuming leaves
the queue empty until a new escalation is queued.

### Crash recovery

The host saves `policy().lifecycle_snapshot()` and verifies it before restart.
Version 1 carries state, absolute time high-water mark and unresolved recovery
event. This plain struct defines no disk encoding. Reapply validated quiet
hours separately. A saved Running state becomes full pause by default. Only
the separate `RestartPolicy::ResumeRunning` opt-in can restore fault-free
Running. Saved pauses retain their mode. Starting, interrupted drain and
Stopped restart fully paused. Unsupported versions latch CorruptState.
Rollback, invalid offsets and unresolved faults block resume until recovery
is acknowledged at valid time. Every restart creates an empty in-memory
agent with no bindings, grants, prior summary or queued work.

## Windows validation outstanding

The packaged Windows app wires the tray and login registration, WinUI
single-instance handoff, and authenticated resident connections separately
from the portable controller above. Verify tray pause/resume and exit,
focus, DPI/theme, login registration, lock-screen privacy, concurrent
launches, and crash recovery on a real Windows device.
See the [Windows PC checklist](windows-pc-acceptance.md). Verify suspend/resume and battery power events,
collector shutdown, time-zone changes, persistence,
drain failures and idle/burst power costs. Linux tests cover decisions only.

## Scheduled jobs

The controller uses the existing workspace crate cyberspine-scheduler
for cadence, missed ticks and overlap accounting. It is maintained in this
repository with offline tests. Reimplementing its tick arithmetic in the
controller would duplicate state. This internal edge adds no external package.

The trusted host passes the current session observation with each job poll.
Unknown lock state blocks admission. The resident evaluates both pause modes,
session and local quiet hours on the same injected clock. The controller
configures no scheduler quiet window. Job deadlines use whole Unix seconds.
Startup, recovery, shutdown and pre-epoch samples do not advance jobs.

A due job held by the resident keeps its original tick and emits one audit
decision on first hold. Changes between blocking reasons do not reset the
hold. Only an open poll consumes it, so the audit bound is one suppression
per job per uninterrupted hold, even across many missed periods. A held
occurrence gets one catch-up even for Skip, like quiet deferral. Already
missed Skip ticks expire once per occurrence before a hold can begin.

The controller processes each due batch synchronously, in ID order. Each
handler returns a fixed outcome. Unwinding panics count as failure. All runs
finish before the batch goes to the audit sink. Scheduling grants no local
action permission. Jobs and holds are in memory only.
