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

An empty database runs v1 then v2 in one transaction. Existing v1 databases
run only v2. The migration replaces duplicated snapshots with references,
drops orphan snapshots left by v1 pruning, and backfills search. Event IDs,
payloads and audit hashes survive unchanged. The last step updates
the `schema_version` entry in `schema_meta`.
Other version values are refused. There is no reverse migration. Keep a
closed pre-upgrade copy if rollback is required.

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

Call `retain(now_ms, Retention::default())` periodically from the agent.
Scheduling is outside the store. In one transaction it deletes observations
strictly older than 24 hours, then keeps the newest rows in each class by
observation time and descending event ID, then clears expired heads.
The default row caps are 10,000 Public, 5,000 Internal, 500 Sensitive and
100 Restricted. Zero removes the whole class. Expiry alone leaves historical
events searchable within the policy. The legacy `prune_events_before` only
applies an age cutoff. Both paths remove associated search rows and leave
audit untouched. Logical deletion does not erase free pages, WAL or backups.

## Privacy and search

Never submit window titles, typed content, clipboard contents, mouse
coordinates, screen pixels, notification bodies, credentials or raw private
communications. Producers must enforce this before persistence, including
audit detail. JSON is opaque and the store cannot recognize secrets.
Use stable class names for source and kind. The database and backups contain
plaintext, including admitted higher-privacy facts. Restrict file access.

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
   storage. It contains SHA-256 of the file and event, state and audit counts.
   Use `receipt.verify(path)` before recovery. Verification checks the digest
   before read-only SQLite open, then integrity, foreign keys, v2, counts
   and the entire audit chain. Protect both files from replacement.
3. Call `receipt.restore(path, fresh_path)`. It verifies before creating
   the destination, refuses overwrite, syncs the copy and verifies again.
   Only after success use `Store::open(fresh_path)` and run retention with
   the current time. Keep the original image unchanged. Opening a restored
   copy for writes can change its digest. Discard partial outputs on error.
   Never use ordinary open to validate a backup, since empty files bootstrap.

## Agent integration

`append_audited_fact` commits the event, trigger-maintained state and a
`fact_admitted` audit entry in one transaction. Replays add no entry.
`current_facts` joins the heads directly and excludes future and expired
observations. `clear_current_source` forgets live references on disable or
an empty or failed poll. Historical events still follow retention.
