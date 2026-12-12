# Dispatch journal v1

Storage decision based on the existing transport recovery model (ordered
attempts, fixed SHA-256 bindings and consent/policy generations). A single
framed log keeps one ordering across all transitions and permits bounded
replay without a second index or database. Reuse workspace sha2 0.11
(RustCrypto, MIT OR Apache-2.0, maintained workspace line) for integrity.
A std hasher lacks a stable cryptographic format. No new external package.

## Contract

Use a trusted, stable private parent directory on a local Linux filesystem.
Provision a **new** directory once with a caller-supplied initial epoch and
unique nonzero 16-byte nonce. Never provision as a fallback on open failure.
New directory and file modes are 0700 and 0600 before umask. Keep all
history, heads, bindings and identifiers sensitive. No declassification,
encryption, request bytes, keys, free text or payload-bearing diagnostics.
Only pass opaque digests and metadata. The caller must enforce retention.

The persistent writer.lock inode combines an advisory exclusive kernel lock
with a one-byte clean/dirty marker. Open validates the log under the lock,
then syncs the dirty marker before handing out a writer. Only explicit close
syncs a clean marker. Drop, process exit or an uncertain append requires
recover with a strictly higher epoch, which is appended and synced before
returning the writer. Recovery never bypasses a held lock or repairs damage.
All writers must cooperate. Protect the directory and marker against changes,
aliases, replacement and restoration while active. There is no defense against
an actor who can replace files outside this protocol.

Append preflights the entire batch, writes in append mode, syncs file then
directory, and only then publishes the new in-memory head. Provision also
syncs the parent directory. Refused pertains only to the current submission.
AmbiguousNoRefund permanently blocks that handle, including clean close.
Reopening cannot resolve whether an external side effect occurred. A missing
frame gives no permission to retry or refund. Keep independent attempt state
as needed. Dispatch eligibility, reference validation, revocation interpretation
and approval consumption remain outside this storage boundary.

## Framing and limits

Each frame contains a big-endian u32 body length, body, then SHA-256 over
the ASCII domain cyberspine.journal.v1 followed by that prefix and body.
The body starts with a big-endian u64 sequence from 1, the previous digest
(32 zero bytes for genesis), and a single tag byte. All other integers are
big-endian u64. Tags in order from 1 through 6 are genesis, advance, witness,
InFlight, revocation and checkpoint. Fields follow declaration order, with
fixed byte arrays inline and revocation witness sequences filling the remainder.
Every eighth frame is a checkpoint of the immediately preceding sequence and
digest. A complete checkpoint can survive without its following event.
Maximum body size is 256 bytes (24 revocation references). One segment permits
4096 frames including checkpoints. Refuse a batch that cannot fit. No rotation.

An incomplete length prefix and a torn body or digest are distinct errors.
Neither exposes partial history. At an exact frame boundary an older valid
prefix is indistinguishable from the original without independent evidence.
Retain checkpoint() or head() separately in rollback-resistant storage and
supply it on every reopen. Replay requires that exact sequence and digest in
the chain. An older anchor cannot detect loss of a later suffix. No external
head store is implemented. SHA-256 chaining alone cannot authenticate a rewrite.

## Platform evidence

Linux tests exercise real files, process exit and injected sync failures.
They do not establish physical power-loss behavior or filesystem guarantees
on other storage. No rename is used here. Windows sharing and lock semantics,
rename/replacement atomicity, file flush and directory metadata durability
are unimplemented and unverified. No topbrain dispatch wiring.
