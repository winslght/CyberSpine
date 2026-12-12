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
the chain. An older anchor cannot detect loss of a later suffix. SHA-256
chaining alone cannot authenticate a rewrite.

## Independent head boundary

Use Linux `AnchoredWriter` with a dedicated `HeadStore` slot throughout a
journal's lifetime. The original `Writer` and `replay` remain low-level APIs
and do not consult this store. Keep the existing frame format. A `StoredHead`
adds the epoch effective at the named sequence to the existing sequence and
chain digest. The digest commits to the genesis nonce. Treat all three fields
as sensitive, including when a check fails. Errors contain only fixed codes.

* Provision once with a new journal and a missing slot. The explicit empty
  journal head is the synced genesis frame at sequence 1. Never initialize
  on open, recover or replay. Interrupted provisioning before first publication
  needs independent intervention.
* On open or recovery the writer locks the journal, reads the slot, checks
  any caller expectation, then verifies the entire chain and the epoch at
  the anchored frame before changing the marker or appending. An older
  expectation yields `StaleHead`, a newer one yields `Rollback`, and different
  fields at the same sequence yield `HeadConflict`. Omitting the expectation
  still requires the slot. A missing anchored frame or mismatched binding
  fails closed. `replay_with_store` performs the same checks on a stable
  caller-supplied snapshot without publishing anything.
* Write the batch, sync log and directory, publish the tip, then acknowledge.
  Only the writer can construct a `Publication`. The backend checks the previous
  head under its update lock, rejects regressions and forks, and accepts an
  identical tip idempotently. It must persist the update before success.
* After journal sync but before publication, the validated journal extension
  is authoritative. Preserve it. Clean open syncs again before catching up.
  Dirty recovery first appends and syncs a higher epoch. An old anchor cannot
  prove that an unpublished suffix survived. After submission any uncertain
  write, publication failure or lost acknowledgement returns
  `AmbiguousNoRefund` and fences the handle, even if both copies agree.
  Recovery cannot supply permission to repeat an external effect.

## Test stores and trust limits

`MemoryHeadStore` loses its slot on drop. The Linux `FileHeadStore` fake
uses a stable private file separate from all journal files. Like the existing
journal it uses big-endian integers and domain-separated SHA-256. A fixed
80-byte slot suffices for epoch and sequence (8 bytes each), digest (32)
and checksum (32, over ASCII `cyberspine.journal.head.v1` then the first
48 bytes). This bounds reads and avoids a parser or second log. Cooperating
accessors lock the same inode. Updates overwrite in place and sync the file
and parent. A torn write can destroy availability. Invalid size, checksum
or sequence fails closed. There is no automatic repair.

A same-user attacker who rewrites or restores both files can defeat rollback
detection. Neither fake provides independent protection. A real backend needs
an independently protected freshness guarantee. Evaluate user-scoped DPAPI
for sealed data or Credential Manager for key custody, assuming processes
running as the same user may still have access. An older valid sealed blob
can be replayed. Evaluate a TPM-backed monotonic counter bound to the head
for freshness, including interrupted updates, reset, wear and recovery.
All Windows and TPM options are unimplemented and unverified here.

## Platform evidence

Linux tests exercise real files, process exit and injected sync failures.
They do not establish physical power-loss behavior or filesystem guarantees
on other storage. No rename is used here. Windows sharing and lock semantics,
rename/replacement atomicity, file flush and directory metadata durability
are unimplemented and unverified. No topbrain dispatch wiring.
