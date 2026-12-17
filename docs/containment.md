# Extension runtime containment

The `cyberspine_manifest::containment` module accounts for fake work in memory.
Keeping it beside validation lets it use the private snapshot digest and trusted
principal without adding a public identity accessor, dependency or admission path.

## Host contract

Create one long-lived `Containment` from the complete trusted `Grants` cohort.
Only exact active snapshot digests can reserve capacity. Aliases of one host
principal share a slot. Identical display IDs from distinct principals do not.
Only digests and numeric slots survive construction. Unknown requests allocate
no state. The host must still enforce current admission, role and provenance.
A permit alone grants no capability.

Serialize calls with a trusted monotonic millisecond clock. Keep the permit
host-side and call `complete` once with success, error or crash. Foreign and
replayed handles cannot release a slot. A missing completion keeps capacity
occupied, including during recovery. There is no timeout or queue. Rebuilding
the cohort resets accounting, so extensions must never control that lifecycle.

All permits and refusals are classified Restricted, including for lower-floor
aliases. Keep counters host-local at the same sensitivity. They report only
saturating totals for admissions, refused starts and failed outcomes plus the
current number of reservations. No input payload or diagnostic text is accepted.

## Initial limits for fake events

- Each principal gets eight attempts per one-second fixed window, including
  busy attempts. At most two may be outstanding. A new window starts on the
  first eligible attempt after expiry. Adjacent windows can allow up to
  sixteen starts close together. Three excess attempts in one window open
  the circuit. The triggering attempt still returns RateLimited.
- Three consecutive errors or crashes in completion order also open it.
  Success resets the streak. Outstanding work drains without closing an open
  circuit or extending its timer.
- After two seconds and full drain, exactly one half-open probe can start.
  Failure doubles the wait up to 32 seconds. Success closes the circuit
  and the next trip starts at two seconds again.
- A clock reading below the last trusted reading refuses starts until the
  clock catches up. A valid completion during rollback releases once, rejects
  the outcome and opens the circuit at the last trusted reading unless already
  open. Elapsed-time comparisons avoid wrapping deadlines.

## Isolation limits

In-process accounting cannot stop a malicious same-user process, interrupt
hung work, or constrain CPU and memory outside this API. Real isolation needs
an OS process boundary and separately validated controls such as a Windows
Job Object and AppContainer. The in-memory containment prototype has no production host integration.
The desktop resident has a separate process path for compatible local
perception packages. See the [plugin contract](plugin-spec.md#v2-进程目录包).
Broader extension isolation and Windows behavior remain to be validated.
