# Resident lifecycle

`cyberspine-resident` is a std-only state machine for the future agent host.
A separate crate lets Linux tests cover lifecycle decisions without importing
collectors, storage, protocols or model providers. The existing sensing registry
still owns the collectors. No new dependency or persistence format is needed.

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
permits collection. Sensing pause allows processing of already gated data.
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
Rollback compares absolute time, so a repeated local hour is safe.

For 22:00–07:00 at UTC+8, quiet begins at 14:00 UTC and ends at 23:00 UTC.
Quiet hours, fan noise or battery power each suppress local-model bursts.
The supplied idle tick allowance and source settings stay unchanged. The
host should also consult quiet() before proactive interruptions. Budgets
are duration limits per tick and burst. No model, timer or power API runs here.

## Windows validation outstanding

On a real Windows device, wire and verify tray pause/resume and exit, focus,
DPI/theme, start-at-login, lock-screen privacy and lock-triggered sensing
pause. Reuse IPC single-instance handling and test concurrent launches and
crash recovery. Verify collector shutdown, time-zone changes, persistence,
drain failures and idle/burst power costs. Linux tests cover decisions only.
