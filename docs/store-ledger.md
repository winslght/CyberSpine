# Local SQLite ledger

The resident agent owns one file through `cyberspine-store`. This spike uses
the workspace's bundled rusqlite, FTS5 and SHA-256. It adds no dependencies.
Run `cargo test -p cyberspine-store` for the migration and file drills.

## Open and upgrade

Use `Store::open` on a private local path. SQLite exclusive locking is set
before WAL and an immediate transaction acquires ownership during open. This
also excludes independent readers. A competing opener gets SQLite BUSY with
a 250 ms busy timeout per lock wait. This is not a deadline for disk I/O.
Use the agent for reads. Leave SQLite's automatic checkpointing enabled.
On clean last close SQLite normally checkpoints and removes the WAL. The
file test checks removal and reopen. After a crash keep sidecars with the
database for recovery. Never copy just the live main file. WAL with
synchronous NORMAL can lose recent commits on power failure.

An empty database runs v1 through v3 in one transaction. Existing v1 and v2
databases run only the remaining migrations. v2 replaces duplicated snapshots
with references, drops orphan snapshots and backfills search. v3 adds private
markers and records explicit Sensitive plaintext permission on individual
events. Legacy Sensitive or Restricted events have no such permission.
Opening refuses those databases and rolls back the migration. It does not
silently grant permission, rewrite or delete their contents. Preserve the
original privately for separate review. There is no automatic remediation
or downgrade. Unknown versions are refused.

- `events` stores the validated fact envelope including JSON, availability
  and the original dedupe key. First insert wins for a retained fact ID.
  Replays return false even if the payload differs. Once pruned, IDs can be reused.
- `current_state` holds one event reference per source and kind. Newer
  observation time wins, with last insert winning ties. Foreign key cascade
  removes a pruned head. `current_fact_id` hides it at or after valid-until,
  even between sweeps. Neither expiry nor deletion revives earlier history.
  Once the head is cleared, the next insert starts a new head without a
  permanent timestamp watermark. Missing state conveys no evidence of inactivity.
- `audit` retains the v1 SHA-256 chain from the zero genesis hash.
  Verification checks links and recomputes hashes in ID order. This detects
  changed fields but provides no independent anchor against tail deletion or
  a rewritten chain. IDs are ordering keys outside the hash. Keep v1
  newline-delimited actor, action and subject labels single-line.

## Retention

The agent calls `retain` on startup. The store has no background timer.
For incremental maintenance call `sweep_batch(now_ms, policy, ttls, limit)`.
Supply a limit from 1 through 256. Each call deletes at most that many events
and markers combined. Other limits fail before any writes. Repeat with the
same clock until zero. The bound covers deleted observations. Metadata checks,
counts, sorting, cascades and FTS maintenance can take additional work.
There is no time or I/O bound.

| Class in sweep order | Default TTL | Default row cap |
| --- | ---: | ---: |
| Restricted | 15 min | 100 |
| Sensitive | 1 h | 500 |
| Internal | 12 h | 5,000 |
| Public | 24 h | 10,000 |

Delete observations strictly before the saturating cutoff of now minus
the lesser of class TTL and global max age (default 24 h). Equality survives
unless over cap. Markers and events share the class cap. Zero cap clears
the class. Remove oldest first, breaking equal times by events before markers,
then ascending row ID within each table. The caller supplies trusted times.
Future dates can delay age removal.

Each affected class adds one `retention_sweep` audit row per batch with class,
count and cutoff only. An empty sweep adds nothing. Audit write failure rolls
back that batch, including changes to heads and search. Prior batches remain
committed. Opening and sweeping reject invalid class, plaintext permission,
observation type or marker bucket. These checks cannot detect valid-looking
misclassification or deliberate database rewriting.

`retain` drains batches with default TTLs and separately clears expired head
references in batches of 256. Expiry alone leaves history intact. The legacy
`prune_events_before` drains by strict cutoff alone and uses that cutoff as
the audit timestamp. Both return deleted observation counts and may run many
transactions. Audit history is never pruned here. Deletion is logical and
does not erase free pages, WAL or backups.

`set_write_limits` optionally rejects fact admission at or above a row or
byte threshold. Defaults are unset. Rows include events, markers and audit.
Bytes use logical database pages and main file size, excluding separate WAL
allocation. A write can overshoot. Audit and cleanup remain writable. Deleting
rows need not shrink the file or reopen admission.

## Privacy and search

Never submit window titles, typed content, clipboard contents, mouse
coordinates, screen pixels, notification bodies, credentials or raw private
communications. Producers must enforce this before persistence, including
audit detail. JSON is opaque and the store cannot recognize secrets.
Use stable class names for source and kind. Restrict database and backup
access. Neither is encrypted.

Both ordinary append methods store Sensitive and Restricted observations as
markers containing only privacy class, observation time and floor(log2) of
the JSON byte length. This still reveals timing, frequency and approximate
size. Each admission creates a separate marker, even for a repeated ID.
A marker clears a matching older or equal head and never appears in fact
reads or search. Only an explicit per-write `SensitiveStorage::AllowPlaintext`
can store a full Sensitive event. Restricted always uses a marker. This
switch supplies no consent or policy evaluation itself. Callers must enforce
those separately.

The `search_terms` view feeds `event_search` at upgrade and on insert.
Only Public and Internal source, kind and a derived keyed/unkeyed label enter
FTS5. No raw dedupe keys, payloads, audit details or higher-privacy rows
enter the index. `search_fact_ids` quotes input as a literal phrase.
The unicode61 test indexes 系统负载 as one uninterrupted run. 系统负载
matches, while 系统 and 负载 each miss. This is token search without
Chinese word segmentation or substring matching.

## Backup and restore drill

1. Choose a fresh UTF-8 file path in a private directory without stale
   sidecars. Call `store.backup(path)`. It checks the chain and counts,
   runs parameterized `VACUUM INTO` on the open writer and verifies the
   compact image. This synchronous operation occupies the writer.
2. Save the returned serializable `BackupReceipt` separately in trusted
   storage. It contains SHA-256 of the file and event, state, private marker
   and audit counts. Older receipts cover markers through the digest alone.
   Use `receipt.verify(path)` before recovery. Verification checks the digest
   before read-only SQLite open, then integrity, foreign keys, compatible v2
   or v3 metadata, counts and the entire audit chain. Protect both files from replacement.
3. Call `receipt.restore(path, fresh_path)`. It verifies before creating
   the destination, refuses overwrite, syncs the copy and verifies again.
   Only after success use `Store::open(fresh_path)` and run retention with
   the current time. Keep the original image unchanged. Opening a restored
   copy for writes can change its digest.
   Never use ordinary open to validate a backup, since empty files bootstrap.

Both operations sync and verify a temporary file in the destination directory,
then publish by hard link without replacing an existing name. Use a private
local filesystem supporting hard links. A crash can leave a private temporary
file. Treat leftovers as full backups. File sync does not guarantee directory
entry durability on power loss. Both images and fresh destinations must be
free of SQLite sidecars. A full image includes any explicitly admitted
Sensitive plaintext. Never share an image as an export.

## Summary and scoped deletion drill

Call `export_summary()` on the recovered store. Each nonempty group exposes
only a typed category, privacy label (absent for audit), count and inclusive
first/last timestamps. Current references overlap events. Even this summary
reveals timing and frequency. Compare with the source at the same revision.

After caller authorization, use `purge_batch(now_ms, label, start..end, limit)`
for one privacy level and observation times from start inclusive to end
exclusive. Each transaction removes at most `limit` observations (1–256) in retention
order, verifies the existing chain before deletion and appends one
`observation_purge` marker with class, interval and count if anything changed.
The row bound excludes chain verification and index maintenance. Recheck
`verify_audit_chain()` and export again. No prior audit entries are removed.
This logical purge leaves earlier backups and possible disk remnants intact.

## Agent integration

`append_audited_fact` commits the event or marker, head changes and a
`fact_admitted` audit entry in one transaction. Duplicate event IDs add no
entry. Marker replays do.
`current_facts` joins the heads directly and excludes future and expired
observations. `clear_current_source` forgets live references on disable or
an empty or failed poll. Historical events still follow retention.
